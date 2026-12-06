//! The apps and module drivers built into the xpanse firmware.
//!
//! - To add an app, add its crate as an optional dependency with an `app-*`
//!   feature (and forward that feature in `xpanse/Cargo.toml`), then add it to
//!   `APP_CATALOG` in `app_loader.rs` behind that feature.
//! - To add a module driver, add its crate as a dependency and a match arm in
//!   `load_driver` in `load_driver.rs`, or in `load_dual_slot_driver` for a
//!   module that spans two slots.

#![no_std]
extern crate alloc;

mod app_loader;
mod load_driver;

use alloc::boxed::Box;
use core::{future::Future, pin::Pin};

use xpanse_api::{
    bus::allocator::BusAllocator,
    gpio_bank::BankPins,
    loader::{AppLoader, DriverLoader, Module},
    registry::Registry,
};

pub use app_loader::AppDescriptor;

/// The apps and drivers built into the firmware.
pub struct Loader;

impl AppLoader for Loader {
    type App = AppDescriptor;

    fn runnable_apps(registry: &Registry) -> impl Iterator<Item = &'static AppDescriptor> + '_ {
        app_loader::runnable_apps(registry)
    }

    fn runnable_app_count(registry: &Registry) -> usize {
        app_loader::runnable_app_count(registry)
    }

    fn runnable_app_at(registry: &Registry, index: usize) -> Option<&'static AppDescriptor> {
        app_loader::runnable_app_at(registry, index)
    }

    fn app_name(app: &AppDescriptor) -> &'static str {
        app.name
    }

    fn run_app<'a>(
        app: &'static AppDescriptor,
        registry: &'a mut Registry,
    ) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        app_loader::run_app(app, registry)
    }
}

impl DriverLoader for Loader {
    async fn load_driver_pair<G1: BankPins, G2: BankPins>(
        modules: (Module<G1>, Module<G2>),
        registry: &mut Registry,
        bus: &mut BusAllocator,
    ) {
        load_driver::load_driver_pair(modules, registry, bus).await
    }
}
