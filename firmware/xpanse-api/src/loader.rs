//! What a loader looks like: the crate that lists which apps and module
//! drivers are built into the firmware.

use alloc::boxed::Box;
use core::future::Future;
use core::pin::Pin;

use crate::bus::allocator::BusAllocator;
use crate::gpio_bank::{BankPins, GpioBank};
use crate::metadata::{ModuleID, ModuleSlot};
use crate::registry::Registry;

/// The apps built into the firmware, as shown by the app picker.
pub trait AppLoader {
    /// One app in the loader's catalog.
    type App: 'static;

    /// The apps whose required resources are available.
    fn runnable_apps(registry: &Registry) -> impl Iterator<Item = &'static Self::App> + '_;

    /// How many apps [`Self::runnable_apps`] returns.
    fn runnable_app_count(registry: &Registry) -> usize;

    /// The app at `index` in [`Self::runnable_apps`].
    fn runnable_app_at(registry: &Registry, index: usize) -> Option<&'static Self::App>;

    /// The name the app picker shows for `app`.
    fn app_name(app: &Self::App) -> &'static str;

    /// Creates and runs `app`, and releases its resources when it exits.
    fn run_app<'a>(
        app: &'static Self::App,
        registry: &'a mut Registry,
    ) -> Pin<Box<dyn Future<Output = ()> + 'a>>;
}

/// A module slot as detected at boot: the module's ID (`None` if the slot is
/// empty), the slot's GPIO bank, and which slot it is.
pub type Module<G> = (Option<ModuleID>, GpioBank<G>, ModuleSlot);

/// The module drivers built into the firmware.
pub trait DriverLoader {
    /// Loads a dual-slot driver or two single-slot drivers for a pair of
    /// neighbouring slots.
    ///
    /// 0 is right, 1 is left for modules.
    fn load_driver_pair<G1: BankPins, G2: BankPins>(
        modules: (Module<G1>, Module<G2>),
        registry: &mut Registry,
        bus: &mut BusAllocator,
    ) -> impl Future<Output = ()>;
}
