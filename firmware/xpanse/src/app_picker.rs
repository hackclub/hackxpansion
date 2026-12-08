extern crate alloc;

use alloc::{boxed::Box, rc::Rc, vec::Vec};

use embassy_futures::select::{Either6, select6};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, with_timeout};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use xpanse_api::interfaces::backlight;
use xpanse_api::interfaces::buttons::Right;
use xpanse_api::{
    interfaces::buttons::{A, B, Button, ButtonRole, Down, Up},
    loader::AppLoader,
    registry::{Registry, ResourceLease},
};
slint::include_modules!();

use crate::{Loader, power};

/// How long the picker waits without input before slowing the system down.
const IDLE_TIMEOUT: Duration = Duration::from_secs(21);
/// How long the picker waits without input before dimming the screen.
const DIM_TIMEOUT: Duration = Duration::from_secs(20);
/// Brightness while dimmed. Never brighter than the level set before.
const DIM_BRIGHTNESS: u8 = 30;
/// Fade time when dimming, and when brightening again on input.
const DIM_FADE: core::time::Duration = core::time::Duration::from_millis(1000);
const UNDIM_FADE: core::time::Duration = core::time::Duration::from_millis(200);

static APP_PICKER_INPUT: Channel<CriticalSectionRawMutex, AppPickerInput, 8> = Channel::new();

#[derive(Clone, Copy)]
enum AppPickerInput {
    Up,
    CycleDown,
    Select,
}

pub fn up() -> bool {
    send_app_picker_input(AppPickerInput::Up)
}

pub fn down() -> bool {
    send_app_picker_input(AppPickerInput::CycleDown)
}

pub fn select() -> bool {
    send_app_picker_input(AppPickerInput::Select)
}

fn send_app_picker_input(input: AppPickerInput) -> bool {
    APP_PICKER_INPUT.try_send(input).is_ok()
}

pub(crate) fn create_app_picker() -> Result<AppPickerUI, slint::PlatformError> {
    AppPickerUI::new()
}

pub(crate) async fn pick_app(
    registry: &mut Registry,
    app_picker: &AppPickerUI,
) -> &'static <Loader as AppLoader>::App {
    loop {
        clear_app_picker_input();
        attach_app_picker(app_picker);

        let app_count = Loader::runnable_app_count(registry);
        let mut selected_index = (app_count > 0).then_some(0);

        app_picker.set_apps(runnable_app_names(registry));
        set_picker_selected_index(app_picker, selected_index);
        if app_picker.show().is_err() {
            defmt::error!("app picker: failed to show UI");
            core::future::pending::<()>().await;
        }

        let mut buttons = PickerButtons::take(registry);

        let selected_index = loop {
            let input = next_input_saving_power(&mut buttons).await;

            match input {
                AppPickerInput::Up => {
                    move_picker_selection(
                        &mut selected_index,
                        app_count,
                        SelectionDirection::Previous,
                    );
                    set_picker_selected_index(app_picker, selected_index);
                }
                AppPickerInput::CycleDown => {
                    move_picker_selection(&mut selected_index, app_count, SelectionDirection::Next);
                    set_picker_selected_index(app_picker, selected_index);
                }
                AppPickerInput::Select => {
                    if let Some(selected_index) = selected_index {
                        break selected_index;
                    }
                }
            }
        };

        if app_picker.hide().is_err() {
            defmt::error!("app picker: failed to hide UI");
        }
        buttons.give_back(registry);

        if let Some(app) = Loader::runnable_app_at(registry, selected_index) {
            return app;
        }

        defmt::warn!("app picker returned an invalid selection");
    }
}

fn attach_app_picker(app_picker: &AppPickerUI) {
    use slint::private_unstable_api::re_exports::{VRc, WindowInner};

    let component = VRc::into_dyn(app_picker.clone_strong().into());
    WindowInner::from_pub(app_picker.window()).set_component(&component);
}

/// Waits for the next input. While none comes, slows the system down after
/// [`IDLE_TIMEOUT`] and fades the screen down after [`DIM_TIMEOUT`]. Both are
/// undone before the input is returned, so it is handled at full speed and
/// brightness.
async fn next_input_saving_power(buttons: &mut PickerButtons) -> AppPickerInput {
    if let Ok(input) = with_timeout(IDLE_TIMEOUT, buttons.next_input()).await {
        return input;
    }
    power::enter_idle();

    let mut dimmed_from = None;
    let input = match with_timeout(DIM_TIMEOUT - IDLE_TIMEOUT, buttons.next_input()).await {
        Ok(input) => input,
        Err(_) => {
            let level = backlight::brightness();
            dimmed_from = Some(level);
            backlight::set_brightness_smooth(level.min(DIM_BRIGHTNESS), DIM_FADE);
            buttons.next_input().await
        }
    };

    power::exit_idle();
    if let Some(level) = dimmed_from {
        backlight::set_brightness_smooth(level, UNDIM_FADE);
    }
    input
}

/// The buttons the picker leases from the registry. Any of them may be
/// missing; the picker can then still be driven through [`up`], [`select`]
/// and the other input functions.
struct PickerButtons {
    select: PickerButton<A>,
    cycle: PickerButton<B>,
    up: PickerButton<Up>,
    down: PickerButton<Down>,
    right: PickerButton<Right>,
}

impl PickerButtons {
    fn take(registry: &mut Registry) -> Self {
        if let Some((select, cycle, up, down, right)) =
            registry.take_resource_set::<PickerControls>()
        {
            return Self {
                select: Some(select),
                cycle: Some(cycle),
                up: Some(up),
                down: Some(down),
                right: Some(right),
            };
        }

        Self {
            select: registry.take_resource(),
            cycle: registry.take_resource(),
            up: registry.take_resource(),
            down: registry.take_resource(),
            right: registry.take_resource(),
        }
    }

    fn give_back(self, registry: &mut Registry) {
        if let Some(select) = self.select {
            registry.return_resource(select);
        }
        if let Some(cycle) = self.cycle {
            registry.return_resource(cycle);
        }
        if let Some(up) = self.up {
            registry.return_resource(up);
        }
        if let Some(down) = self.down {
            registry.return_resource(down);
        }
        if let Some(right) = self.right {
            registry.return_resource(right);
        }
    }

    async fn next_input(&mut self) -> AppPickerInput {
        match select6(
            wait_for_picker_button(self.select.as_mut(), AppPickerInput::Select),
            wait_for_picker_button(self.cycle.as_mut(), AppPickerInput::CycleDown),
            wait_for_picker_button(self.up.as_mut(), AppPickerInput::Up),
            wait_for_picker_button(self.down.as_mut(), AppPickerInput::CycleDown),
            wait_for_picker_button(self.right.as_mut(), AppPickerInput::Select),
            APP_PICKER_INPUT.receive(),
        )
        .await
        {
            Either6::First(input)
            | Either6::Second(input)
            | Either6::Third(input)
            | Either6::Fourth(input)
            | Either6::Fifth(input)
            | Either6::Sixth(input) => input,
        }
    }
}

type PickerButton<R> = Option<ResourceLease<Box<dyn Button<R>>>>;
type PickerControls = (
    Box<dyn Button<A>>,
    Box<dyn Button<B>>,
    Box<dyn Button<Up>>,
    Box<dyn Button<Down>>,
    Box<dyn Button<Right>>,
);

async fn wait_for_picker_button<R: ButtonRole>(
    button: Option<&mut ResourceLease<Box<dyn Button<R>>>>,
    input: AppPickerInput,
) -> AppPickerInput {
    match button {
        Some(button) => {
            button.resource_mut().wait_for_pressed().await;
            input
        }
        None => core::future::pending().await,
    }
}

fn clear_app_picker_input() {
    while APP_PICKER_INPUT.try_receive().is_ok() {}
}

fn runnable_app_names(registry: &Registry) -> ModelRc<SharedString> {
    let names = Loader::runnable_apps(registry)
        .map(|app| SharedString::from(Loader::app_name(app)))
        .collect::<Vec<_>>();

    ModelRc::from(Rc::new(VecModel::from(names)))
}

enum SelectionDirection {
    Previous,
    Next,
}

fn move_picker_selection(
    selected_index: &mut Option<usize>,
    app_count: usize,
    direction: SelectionDirection,
) {
    if app_count == 0 {
        *selected_index = None;
        return;
    }

    let next_index = match (*selected_index, direction) {
        // the two none cases are only for safety, they could be replaced with _ => 0
        (None, SelectionDirection::Previous) => app_count - 1,
        (None, SelectionDirection::Next) => 0,
        (Some(0), SelectionDirection::Previous) => app_count - 1,
        (Some(index), SelectionDirection::Previous) => index - 1,
        (Some(index), SelectionDirection::Next) => (index + 1) % app_count,
    };

    *selected_index = Some(next_index);
}

fn set_picker_selected_index(app_picker: &AppPickerUI, selected_index: Option<usize>) {
    app_picker.set_selected_index(selected_index.map(|index| index as i32).unwrap_or(-1));
}
