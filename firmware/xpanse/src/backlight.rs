//! Display backlight driver.
//!
//! The backlight pin (GPIO 31) shares hardware PWM slice 7 with GPIO 2 of the
//! front-right module bank, so hardware PWM would clash with modules. Instead
//! the backlight is dimmed with a small PIO PWM program on one state machine.
//! If no PIO state machine is free after the drivers have loaded, the
//! backlight falls back to plain on/off.

extern crate alloc;

use alloc::boxed::Box;
use core::time::Duration;

use embassy_futures::select::{Either, select};
use embassy_rp::{
    Peri, clocks,
    gpio::{Level, Output},
    peripherals::PIN_31,
    pio::{Common, Direction, Instance, Pin, StateMachine},
    pio_programs::pwm::{PioPwm, PioPwmProgram},
};
use embassy_time::{Instant, Timer};
use xpanse_api::{
    bus::{allocator::BusAllocator, pio::PioProgramPin},
    interfaces::backlight,
    with_pio,
};

/// Instructions used by embassy's PIO PWM program.
const PWM_PROGRAM_INSTRUCTIONS: u8 = 7;
/// PWM period: 125 us gives 8 kHz at full speed. The PIO runs from clk_sys,
/// so in `crate::power`'s idle mode (clk_sys / 8) this becomes 1 kHz, still
/// flicker-free. The duty cycle, and so the brightness, does not change.
const PWM_PERIOD: Duration = Duration::from_micros(125);
/// The PIO PWM loop takes 3 cycles per count.
const PIO_CYCLES_PER_COUNT: u32 = 3;

trait PwmOutput {
    /// Sets the number of counts per period that the output is high.
    fn set_high_counts(&mut self, counts: u32);
}

/// embassy's PIO PWM program running on one state machine.
///
/// The program pulls a new high time from the TX FIFO at the start of every
/// period and keeps the previous one if the FIFO is empty.
struct PioBacklight<PIO: Instance + 'static, const SM: usize> {
    sm: StateMachine<'static, PIO, SM>,
    _pin: Pin<'static, PIO>,
}

impl<PIO: Instance, const SM: usize> PwmOutput for PioBacklight<PIO, SM> {
    fn set_high_counts(&mut self, counts: u32) {
        self.sm.tx().push(counts);
    }
}

/// Stands in for GPIO 32 when requesting the state machine.
///
/// embassy counts the PWM program's optional side-set as two pins, so for the
/// backlight on GPIO 31 it treats the program as using GPIO 31 and 32 and puts
/// the PIO block in the GPIO 16-47 window. Passing GPIO 32 too makes the
/// allocator pick a block whose window agrees, so the backlight cannot move
/// the window under a module's PIO bus.
struct SideSetWindowEnd;

impl PioProgramPin for SideSetWindowEnd {
    fn pio_pin_number(&self) -> u8 {
        32
    }
}

pub struct Backlight(BacklightOutput);

enum BacklightOutput {
    Pwm {
        output: Box<dyn PwmOutput>,
        period_counts: u32,
    },
    OnOff(Output<'static>),
}

impl Backlight {
    /// Sets up the backlight, preferring PIO PWM and falling back to on/off.
    ///
    /// Call this after the module drivers have loaded, so modules get first
    /// pick of the PIO blocks.
    pub fn new(pin: Peri<'static, PIN_31>, bus_allocator: &mut BusAllocator) -> Self {
        let Some(access) =
            bus_allocator.request_pio_sized(&[&pin, &SideSetWindowEnd], PWM_PROGRAM_INSTRUCTIONS)
        else {
            defmt::warn!("backlight: no free PIO state machine, brightness is on/off only");
            return Self(BacklightOutput::OnOff(Output::new(pin, Level::Low)));
        };

        let output = with_pio!(access, common, sm, start_pio_pwm(common, sm, pin));
        let period_counts = clocks::clk_sys_freq() / 1_000_000 / PIO_CYCLES_PER_COUNT
            * PWM_PERIOD.as_micros() as u32;
        defmt::info!(
            "backlight: PIO PWM ready, {} counts per period",
            period_counts
        );
        Self(BacklightOutput::Pwm {
            output,
            period_counts,
        })
    }

    /// Applies a perceptual brightness level (0 = off, 255 = full).
    pub fn apply(&mut self, level: u8) {
        match &mut self.0 {
            BacklightOutput::Pwm {
                output,
                period_counts,
            } => {
                // Gamma 2 so that equal level steps look like equal brightness steps.
                let level = u32::from(level);
                let max = u32::from(backlight::MAX_BRIGHTNESS);
                output.set_high_counts(*period_counts * level * level / (max * max));
            }
            BacklightOutput::OnOff(pin) => {
                pin.set_level(if level > 0 { Level::High } else { Level::Low })
            }
        }
    }
}

fn start_pio_pwm<PIO: Instance, const SM: usize>(
    common: &mut Common<'static, PIO>,
    sm: StateMachine<'static, PIO, SM>,
    pin: Peri<'static, PIN_31>,
) -> Box<dyn PwmOutput> {
    let program = PioPwmProgram::new(common);
    let mut pwm = PioPwm::new(common, sm, pin, &program);
    pwm.set_period(PWM_PERIOD);
    pwm.set_level(0);
    let (mut sm, pin) = pwm.release();

    // `PioPwm::new` sets the pin direction before it applies the program's
    // config, and applying the config moves the block to the GPIO 16-47
    // window (see `SideSetWindowEnd`). The direction set earlier then belongs
    // to another pin and GPIO 31 is never driven. Set it again in the final
    // window.
    sm.set_pins(Level::Low, &[&pin]);
    sm.set_pin_dirs(Direction::Out, &[&pin]);
    sm.set_enable(true);

    Box::new(PioBacklight { sm, _pin: pin })
}

/// Time between steps of a fade. Well above the 2 ms the PIO FIFO needs
/// between updates (see [`backlight_task`]), and fast enough to look smooth.
const FADE_STEP: embassy_time::Duration = embassy_time::Duration::from_millis(10);

/// Keeps the backlight in sync with the level set through
/// [`xpanse_api::interfaces::backlight::set_brightness`] and
/// [`xpanse_api::interfaces::backlight::set_brightness_smooth`].
#[embassy_executor::task]
pub async fn backlight_task(mut backlight: Backlight) {
    let mut level = backlight::brightness();
    backlight.apply(level);
    let mut next_target = None;
    loop {
        let target = match next_target.take() {
            Some(target) => target,
            None => backlight::wait_for_brightness_change().await,
        };
        let fade = backlight::fade_duration();
        if fade.is_zero() {
            level = target;
            backlight.apply(level);
            // The PIO picks up one new level per PWM period from a 4-deep
            // FIFO. Waiting a couple of periods between updates keeps the FIFO
            // from overflowing and dropping the latest level.
            Timer::after_millis(2).await;
        } else {
            next_target = fade_to(&mut backlight, &mut level, target, fade).await;
        }
    }
}

/// Steps `level` towards `target` over `fade`. If the brightness is changed
/// again before the fade ends, stops where it got to and returns the new
/// target, so the next change starts from the level on screen.
async fn fade_to(
    backlight: &mut Backlight,
    level: &mut u8,
    target: u8,
    fade: Duration,
) -> Option<u8> {
    let start = Instant::now();
    let from = i64::from(*level);
    let distance = i64::from(target) - from;
    let fade_us = u64::try_from(fade.as_micros()).unwrap_or(u64::MAX);

    loop {
        let elapsed_us = start.elapsed().as_micros().min(fade_us);
        // The level is perceptual (gamma is applied in `apply`), so a linear
        // ramp here looks like an even fade.
        let step = (i128::from(distance) * i128::from(elapsed_us) / i128::from(fade_us)) as i64;
        *level = (from + step) as u8;
        backlight.apply(*level);
        if elapsed_us >= fade_us {
            return None;
        }

        if let Either::Second(new_target) = select(
            Timer::after(FADE_STEP),
            backlight::wait_for_brightness_change(),
        )
        .await
        {
            return Some(new_target);
        }
    }
}
