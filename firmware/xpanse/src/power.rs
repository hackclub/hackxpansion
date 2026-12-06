//! Runtime switching between full speed and a low-power idle mode.
//!
//! Idle mode divides clk_sys by [`IDLE_SYS_CLK_DIV`] and lowers the core
//! voltage to [`IDLE_CORE_VOLTAGE`]. PLL_SYS keeps running, so going back to
//! full speed is just a divider write once the voltage is back up.
//!
//! clk_sys is shared by both cores, the bus fabric, DMA and every PIO block,
//! so all of them slow down while idle. clk_peri comes from PLL_SYS (see
//! `main.rs`), so hardware SPI, I2C and UART keep their rates. The timer ticks
//! come from clk_ref, so `embassy_time` is unaffected.
//!
//! embassy-rp caches clock frequencies at init and does not know about this
//! switch: [`embassy_rp::clocks::clk_sys_freq`] keeps reporting the full-speed
//! value while idle. Only enter idle mode when nothing reads it or relies on
//! clk_sys timing (such as a PIO UART).

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use embassy_rp::{clocks::CoreVoltage, pac};

/// clk_sys = PLL_SYS / this while idle: 150 MHz / 8 = 18.75 MHz.
const IDLE_SYS_CLK_DIV: u16 = 8;
/// Core voltage while idle. The RP2350 only documents 1.10 V at up to
/// 150 MHz; 0.90 V has plenty of margin at 18.75 MHz.
const IDLE_CORE_VOLTAGE: CoreVoltage = CoreVoltage::V0_90;
/// Brown-out threshold while idle: 0.731 V, the value embassy-rp recommends
/// for 0.90 V. The default threshold is too close to the idle voltage.
const IDLE_BOD_VSEL: u8 = 0b00110;
/// POWMAN registers only accept writes that carry this password in the top
/// 16 bits (RP2350 datasheet, section 6.4).
const POWMAN_PASSWORD: u32 = 0x5AFE << 16;
/// Extra settling time after the regulator reports that it reached a higher
/// voltage, in clk_sys cycles. At 18.75 MHz this is about 50 us.
const VOLTAGE_RAISE_SETTLE_CYCLES: u32 = 1_000;

static IDLE: AtomicBool = AtomicBool::new(false);
static FULL_SPEED_VREG_VSEL: AtomicU8 = AtomicU8::new(0);
static FULL_SPEED_BOD_VSEL: AtomicU8 = AtomicU8::new(0);

/// Slows the system down. Order: clock, then brown-out threshold, then
/// voltage, so the core never runs fast on a low voltage and the lower
/// voltage never trips the brown-out detector.
pub fn enter_idle() {
    defmt::info!("going idle");

    critical_section::with(|_| {
        if IDLE.load(Ordering::Relaxed) {
            return;
        }

        set_sys_clk_div(IDLE_SYS_CLK_DIV);

        let powman = pac::POWMAN;
        FULL_SPEED_BOD_VSEL.store(powman.bod().read().vsel(), Ordering::Relaxed);
        FULL_SPEED_VREG_VSEL.store(powman.vreg().read().vsel(), Ordering::Relaxed);
        set_bod_vsel(IDLE_BOD_VSEL);
        set_vreg_vsel(IDLE_CORE_VOLTAGE as u8);

        IDLE.store(true, Ordering::Relaxed);
    });
}

/// Returns to full speed, in the reverse order of [`enter_idle`]: voltage up
/// and settled, then brown-out threshold, then clock.
pub fn exit_idle() {
    defmt::info!("exiting idle");
    critical_section::with(|_| {
        if !IDLE.load(Ordering::Relaxed) {
            return;
        }

        let powman = pac::POWMAN;
        set_vreg_vsel(FULL_SPEED_VREG_VSEL.load(Ordering::Relaxed));
        while powman.vreg().read().update_in_progress() {}
        cortex_m::asm::delay(VOLTAGE_RAISE_SETTLE_CYCLES);
        set_bod_vsel(FULL_SPEED_BOD_VSEL.load(Ordering::Relaxed));

        set_sys_clk_div(1);

        IDLE.store(false, Ordering::Relaxed);
    });
}

fn set_sys_clk_div(div: u16) {
    pac::CLOCKS.clk_sys_div().write(|w| {
        w.set_int(div);
        w.set_frac(0);
    });
}

fn set_vreg_vsel(vsel: u8) {
    pac::POWMAN.vreg().modify(|w| {
        w.0 = (w.0 & 0x0000_FFFF) | POWMAN_PASSWORD;
        w.set_vsel(vsel);
    });
}

fn set_bod_vsel(vsel: u8) {
    pac::POWMAN.bod().modify(|w| {
        w.0 = (w.0 & 0x0000_FFFF) | POWMAN_PASSWORD;
        w.set_vsel(vsel);
    });
}
