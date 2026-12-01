//! App- and driver-facing hardware capabilities.
//!
//! These interfaces hide board-specific implementations behind stable resource
//! types that can be registered by drivers and leased by apps.

/// Shared RP235x ADC service.
pub mod adc;
/// Display backlight brightness.
pub mod backlight;
/// Active-low button capabilities and role markers.
pub mod buttons;
/// GPIO LED output capabilities and role markers.
pub mod leds;
/// NFC device capabilities and role markers.
pub mod nfc;
/// USB peripheral resources.
pub mod usb;
/// Direct RGB565 framebuffer resources.
pub mod video;
