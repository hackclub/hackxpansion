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
//!
//! // Fade to half brightness over 500 ms instead of jumping there.
//! backlight::set_brightness_smooth(128, core::time::Duration::from_millis(500));
//! ```

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use core::time::Duration;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

/// Full brightness.
pub const MAX_BRIGHTNESS: u8 = u8::MAX;

/// Brightness after boot.
pub const DEFAULT_BRIGHTNESS: u8 = MAX_BRIGHTNESS;

static BRIGHTNESS: AtomicU8 = AtomicU8::new(DEFAULT_BRIGHTNESS);
/// Fade time of the latest change, in milliseconds.
static FADE_MS: AtomicU32 = AtomicU32::new(0);
static BRIGHTNESS_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Sets the screen brightness, from 0 (backlight off) to [`MAX_BRIGHTNESS`].
///
/// The new level takes effect within a few milliseconds and is remembered
/// across app switches until the console is powered off or reset.
///
/// Setting 0 turns the backlight off completely. If you do this, make sure
/// your app restores a visible level before it exits.
pub fn set_brightness(level: u8) {
    set_brightness_smooth(level, Duration::ZERO);
}

/// Like [`set_brightness`], but fades from the current level to `level` over
/// `fade` instead of jumping there. A change made while a fade is running
/// starts from wherever that fade had got to.
///
/// The fade time is rounded down to whole milliseconds and capped at about
/// 49 days.
pub fn set_brightness_smooth(level: u8, fade: Duration) {
    let fade_ms = u32::try_from(fade.as_millis()).unwrap_or(u32::MAX);
    FADE_MS.store(fade_ms, Ordering::Relaxed);
    BRIGHTNESS.store(level, Ordering::Relaxed);
    BRIGHTNESS_CHANGED.signal(());
}

/// Returns the screen brightness last set, from 0 to [`MAX_BRIGHTNESS`].
///
/// While a fade runs this is the level being faded to, not the level the
/// screen shows at that moment.
pub fn brightness() -> u8 {
    BRIGHTNESS.load(Ordering::Relaxed)
}

/// Returns how long the latest change should take to fade in, as given to
/// [`set_brightness_smooth`]. Zero for [`set_brightness`].
///
/// Used by the platform's backlight task.
pub fn fade_duration() -> Duration {
    Duration::from_millis(u64::from(FADE_MS.load(Ordering::Relaxed)))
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
