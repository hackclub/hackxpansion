//! Display backlight brightness.
//!
//! Any app can change the screen brightness with
//! [`set_brightness`](crate::interfaces::backlight::set_brightness). The
//! level is kept in RAM, so it stays in effect after the app exits and while
//! other apps run, until it is changed again or the console loses power. After
//! a power cycle or reset the brightness returns to
//! [`DEFAULT_BRIGHTNESS`](crate::interfaces::backlight::DEFAULT_BRIGHTNESS).
//!
//! Levels are perceptual: the platform applies a gamma curve, so a level of
//! 128 looks roughly half as bright as 255.
//!
//! # Example
//!
//! ```ignore
//! use xpanse_api::interfaces::backlight;
//!
//! // Dim the screen a little more on every press, wrapping to full brightness.
//! let next = backlight::brightness().checked_sub(32).unwrap_or(backlight::MAX_BRIGHTNESS);
//! backlight::set_brightness(next);
//! ```

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

/// Full brightness.
pub const MAX_BRIGHTNESS: u8 = u8::MAX;

/// Brightness after boot.
pub const DEFAULT_BRIGHTNESS: u8 = MAX_BRIGHTNESS;

static BRIGHTNESS: AtomicU8 = AtomicU8::new(DEFAULT_BRIGHTNESS);
static BRIGHTNESS_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Sets the screen brightness, from 0 (backlight off) to [`MAX_BRIGHTNESS`].
///
/// The new level takes effect within a few milliseconds and is remembered
/// across app switches until the console is powered off or reset.
///
/// Setting 0 turns the backlight off completely. If you do this, make sure
/// your app restores a visible level before it exits.
pub fn set_brightness(level: u8) {
    BRIGHTNESS.store(level, Ordering::Relaxed);
    BRIGHTNESS_CHANGED.signal(());
}

/// Returns the current screen brightness, from 0 to [`MAX_BRIGHTNESS`].
pub fn brightness() -> u8 {
    BRIGHTNESS.load(Ordering::Relaxed)
}

/// Waits until the brightness is changed with [`set_brightness`] and returns
/// the new level.
///
/// Used by the platform's backlight task. Several changes made in quick
/// succession are merged, and only the latest level is returned.
pub async fn wait_for_brightness_change() -> u8 {
    BRIGHTNESS_CHANGED.wait().await;
    brightness()
}
