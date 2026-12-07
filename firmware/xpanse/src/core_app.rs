extern crate alloc;

use alloc::{boxed::Box, rc::Rc, vec::Vec};
use core::future::Future;

use embassy_futures::select::{Either, select as select_future};
use embassy_time::{Duration, Instant, Timer};

use crate::{
    Loader,
    app_picker::{create_app_picker, pick_app},
    core_driver::take_registry,
    display::{self, Lcd, init_display},
    resource_split::*,
};
use slint::platform::{
    Platform,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
};
use static_cell::{ConstStaticCell, StaticCell};
use xpanse_api::interfaces::video;
use xpanse_api::loader::AppLoader;

pub use crate::app_picker::{down, left, right, select, up};

static DRIVER_BUFFER: StaticCell<[u8; 512]> = StaticCell::new();
static DISPLAY_BUFFER: ConstStaticCell<
    [Rgb565Pixel; display::WIDTH as usize * display::HIGHT as usize],
> = ConstStaticCell::new([Rgb565Pixel(0); display::WIDTH as usize * display::HIGHT as usize]);

#[embassy_executor::task]
pub async fn ui_core_task(display_peris: DisplayPeris) {
    defmt::info!("ui_core: task started on core 0");
    defmt::info!("ui_core: initializing display");

    let driver_buffer = DRIVER_BUFFER.init([0_u8; 512]);
    let mut disp = match init_display(
        display_peris.spi,
        display_peris.clk,
        display_peris.mosi,
        display_peris.rst.into(),
        display_peris.cs.into(),
        display_peris.dc.into(),
        display_peris.dma,
        driver_buffer,
    ) {
        Ok(disp) => disp,
        Err(e) => {
            defmt::error!("ui_core: failed to initialize display: {:#?}", e);
            return;
        }
    };
    // The backlight is driven from core 1 once the drivers have loaded, see
    // `crate::backlight`.
    defmt::info!("ui_core: display initialized");

    defmt::info!("ui_core: initializing Slint platform");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    if slint::platform::set_platform(Box::new(XpansePlatform {
        window: window.clone(),
    }))
    .is_err()
    {
        defmt::error!("ui_core: failed to initialize Slint platform");
        return;
    }

    window.set_size(slint::PhysicalSize::new(
        display::WIDTH as u32,
        display::HIGHT as u32,
    ));

    let display_buffer = DISPLAY_BUFFER.take();
    let (frame_buffer, frame_display) =
        match video::rgb565_frame_buffer(&mut display_buffer[..], display::WIDTH, display::HIGHT) {
            Ok(frame_buffer) => frame_buffer,
            Err(error) => {
                defmt::error!("ui_core: failed to create framebuffer: {}", error);
                return;
            }
        };
    defmt::info!(
        "ui_core: Slint platform ready at {}x{}",
        display::WIDTH,
        display::HIGHT
    );

    defmt::info!("ui_core: waiting for registry from core 1");
    let mut registry = take_registry().await;
    registry.register_platform(frame_buffer);
    defmt::info!("ui_core: registry received");

    let app_picker = match create_app_picker() {
        Ok(app_picker) => app_picker,
        Err(_) => {
            defmt::error!("ui_core: failed to create app picker");
            return;
        }
    };
    defmt::info!("ui_core: boot complete, app picker ready");

    let mut screen = ScreenState::default();
    loop {
        let app = drive_ui_until(
            &window,
            &mut disp,
            &frame_display,
            &mut screen,
            pick_app(&mut registry, &app_picker),
        )
        .await;

        defmt::info!("starting selected app: {}", Loader::app_name(app));
        drive_ui_until(
            &window,
            &mut disp,
            &frame_display,
            &mut screen,
            Loader::run_app(app, &mut registry),
        )
        .await;
        defmt::info!("selected app returned");
    }
}

/// What the display currently shows. Kept across apps: an app that used
/// direct video leaves its last frame on screen and in the shared buffer, and
/// the UI shown after it has to know that to draw itself in full.
#[derive(Default)]
struct ScreenState {
    /// Token of the direct-video frame last sent to the display.
    direct_frame_token: u64,
    /// Whether the display shows direct video rather than the Slint UI.
    direct_frame_active: bool,
}

async fn drive_ui_until<F>(
    window: &MinimalSoftwareWindow,
    lcd: &mut Lcd,
    frame_display: &video::Rgb565FrameDisplay,
    screen: &mut ScreenState,
    future: F,
) -> F::Output
where
    F: Future,
{
    let ui_future = async {
        loop {
            render_ui(window, lcd, frame_display, screen).await;
            wait_for_next_ui_tick(window).await;
        }
    };

    match select_future(future, ui_future).await {
        Either::First(output) => output,
        Either::Second(_) => unreachable!(),
    }
}

/// Sends the current direct-video frame or the parts of the Slint UI that
/// changed to the display. Transfers run with DMA; while this awaits them the
/// app future keeps running.
async fn render_ui(
    window: &MinimalSoftwareWindow,
    lcd: &mut Lcd,
    frame_display: &video::Rgb565FrameDisplay,
    screen: &mut ScreenState,
) {
    if let Some(frame) = frame_display.active_frame() {
        let token = frame.token();
        if token != screen.direct_frame_token {
            render_direct_frame(lcd, &frame, !screen.direct_frame_active).await;
            // A revision presented during the transfer has a newer token and
            // is sent on the next tick.
            screen.direct_frame_token = token;
        }
        screen.direct_frame_active = true;
        return;
    }

    // Direct video just ended. The app drew over the shared buffer, so what
    // Slint last rendered there is gone, and the display still shows the
    // app's last frame: the whole UI has to be drawn and sent again, not
    // only the parts Slint thinks changed.
    let full_repaint = core::mem::take(&mut screen.direct_frame_active);
    screen.direct_frame_token = 0;
    if full_repaint {
        window.request_redraw();
    }
    slint::platform::update_timers_and_animations();

    // Render into the buffer and note which rows changed.
    let mut dirty_rows: Vec<(u16, u16)> = Vec::new();
    window.draw_if_needed(|renderer| {
        if full_repaint {
            // A new buffer is always rendered in full.
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
        }
        frame_display.with_buffer_mut(|display_buffer| {
            let dirty_region = renderer.render(display_buffer, display::WIDTH as usize);
            for (origin, size) in dirty_region.iter() {
                dirty_rows.push((origin.y as u16, size.height as u16));
            }
        });
        if full_repaint {
            renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
        }
    });
    if dirty_rows.is_empty() {
        return;
    }

    let Some(buffer) = frame_display.with_buffer_mut(|buffer| (buffer.as_ptr(), buffer.len()))
    else {
        return;
    };
    // SAFETY: the buffer is the 'static DISPLAY_BUFFER, and nothing renders
    // into it again before this loop has finished sending.
    let buffer: &'static [Rgb565Pixel] = unsafe { core::slice::from_raw_parts(buffer.0, buffer.1) };
    let width = usize::from(display::WIDTH);
    for (y, height) in dirty_rows {
        // Whole rows are contiguous in the buffer, so each dirty rectangle
        // is sent as the full-width rows it covers, in one transfer.
        let start = usize::from(y) * width;
        lcd.write_pixels(0, y, display::WIDTH, height, &buffer[start..])
            .await;
    }
}

async fn render_direct_frame(lcd: &mut Lcd, frame: &video::PresentedFrame, clear_background: bool) {
    let width = frame.width();
    let height = frame.height();
    if width > display::WIDTH || height > display::HIGHT {
        defmt::error!("ui_core: direct framebuffer is larger than the display");
        return;
    }

    if clear_background {
        lcd.fill(0, 0, display::WIDTH, display::HIGHT, 0).await;
    }

    let (pixels, len) = frame.with_pixels(|pixels| (pixels.as_ptr(), pixels.len()));
    // SAFETY: frames live in the 'static DISPLAY_BUFFER. The app may draw its
    // next frame into it while this one is sent, which can tear but is safe.
    let pixels: &'static [Rgb565Pixel] = unsafe { core::slice::from_raw_parts(pixels, len) };
    lcd.write_pixels(
        (display::WIDTH - width) / 2,
        (display::HIGHT - height) / 2,
        width,
        height,
        pixels,
    )
    .await;
}

async fn wait_for_next_ui_tick(window: &MinimalSoftwareWindow) {
    if window.has_active_animations() {
        Timer::after_millis(10).await;
        return;
    }

    if let Some(duration) = slint::platform::duration_until_next_timer_update() {
        Timer::after(Duration::from_nanos(duration.as_nanos() as u64)).await;
    } else {
        Timer::after_millis(10).await;
    }
}

struct XpansePlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for XpansePlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> core::time::Duration {
        Instant::now().duration_since(Instant::from_secs(0)).into()
    }
}
