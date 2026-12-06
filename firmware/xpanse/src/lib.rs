#![no_std]
extern crate alloc;

pub mod adc;
pub mod adc_mapping;
mod app_picker;
pub mod backlight;
pub mod bus;
pub mod core_app;
pub mod core_driver;
pub mod display;
pub mod hotplug;
pub mod power;
pub mod resource_split;

/// The apps and module drivers built into the firmware, see `xpanse-loader`.
/// The firmware uses it through the `xpanse_api::loader` traits.
pub(crate) type Loader = xpanse_loader::Loader;
