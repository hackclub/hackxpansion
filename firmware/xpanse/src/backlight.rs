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

use embassy_rp::{
    Peri, clocks,
    gpio::{Level, Output},
    peripherals::PIN_31,
    pio::{Common, Instance, StateMachine},
    pio_programs::pwm::{PioPwm, PioPwmProgram},
};
use embassy_time::Timer;
use xpanse_api::{bus::allocator::BusAllocator, interfaces::backlight, with_pio};

/// Instructions used by embassy's PIO PWM program.
const PWM_PROGRAM_INSTRUCTIONS: u8 = 7;
/// PWM period: 500 us gives a 2 kHz flicker-free backlight.
const PWM_PERIOD: Duration = Duration::from_micros(500);
/// The PIO PWM loop takes 3 cycles per count.
const PIO_CYCLES_PER_COUNT: u32 = 3;

trait PwmOutput {
    /// Sets the number of counts per period that the output is high.
    fn set_high_counts(&mut self, counts: u32);
}

impl<PIO: Instance, const SM: usize> PwmOutput for PioPwm<'static, PIO, SM> {
    fn set_high_counts(&mut self, counts: u32) {
        self.set_level(counts);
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
        let Some(access) = bus_allocator.request_pio_sized(&[&pin], PWM_PROGRAM_INSTRUCTIONS)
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
    pwm.start();
    Box::new(pwm)
}

/// Keeps the backlight in sync with the level set through
/// [`xpanse_api::interfaces::backlight::set_brightness`].
#[embassy_executor::task]
pub async fn backlight_task(mut backlight: Backlight) {
    backlight.apply(backlight::brightness());
    loop {
        let level = backlight::wait_for_brightness_change().await;
        backlight.apply(level);
        // The PIO picks up one new level per PWM period from a 4-deep FIFO.
        // Waiting a couple of periods between updates keeps the FIFO from
        // overflowing and dropping the latest level.
        Timer::after_millis(2).await;
    }
}
