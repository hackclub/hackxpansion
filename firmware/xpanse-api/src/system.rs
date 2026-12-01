//! Console-wide system control.

use embassy_rp::pac;

/// Resets the whole console, as if it had been power cycled.
///
/// The firmware boots again from scratch: modules are detected, drivers are
/// loaded and the app picker is shown. Anything kept only in RAM is lost,
/// including the current screen brightness. Data written with
/// [`crate::storage`] is kept.
///
/// Can be called from either core. This function never returns.
///
/// # Example
///
/// ```ignore
/// use xpanse_api::system;
///
/// // Restart after the user changed a setting that is only read at boot.
/// system::reset();
/// ```
pub fn reset() -> ! {
    defmt::info!("system: resetting console");

    // Let the watchdog reset every power domain except the oscillators, like
    // the Pico SDK's `watchdog_reboot`. The RP2350 layout differs from the
    // RP2040 one: bits 0..=24 are PROC_COLD, OTP, ROSC (2), XOSC (3), ...,
    // XIP, SIO, ACCESSCTRL, PROC0, PROC1.
    let mut wdsel = pac::psm::regs::Wdsel(0x01ff_ffff);
    wdsel.set_rosc(false);
    wdsel.set_xosc(false);
    pac::PSM.wdsel().write_value(wdsel);
    let watchdog = pac::WATCHDOG;
    watchdog.ctrl().modify(|w| {
        // Reset even while a debugger is attached.
        w.set_pause_dbg0(false);
        w.set_pause_dbg1(false);
        w.set_pause_jtag(false);
        w.set_enable(true);
    });
    watchdog.ctrl().modify(|w| w.set_trigger(true));

    loop {
        core::hint::spin_loop();
    }
}
