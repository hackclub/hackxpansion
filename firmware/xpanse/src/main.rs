#![no_std]
#![no_main]

extern crate alloc;

use defmt::*;
use embassy_executor::Executor;
use embassy_rp::multicore::{Stack, spawn_core1};
use embedded_alloc::LlffHeap as Heap;
use static_cell::StaticCell;
use xpanse::{
    core_app::ui_core_task, core_driver::app_core_task, resource_split::*, split_resources,
};
use {defmt_rtt as _, panic_probe as _};

// Program metadata for `picotool info`.
// This isn't needed, but it's recommended to have these minimal entries.
#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"Hackxpansion"),
    embassy_rp::binary_info::rp_program_description!(c"Firmware for Hackxpansion"),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];

static mut CORE1_STACK: Stack<16384> = Stack::new();
static EXECUTOR0: StaticCell<Executor> = StaticCell::new();
static EXECUTOR1: StaticCell<Executor> = StaticCell::new();

#[global_allocator]
static HEAP: Heap = Heap::empty();
const HEAP_SIZE: usize = 64 * 1024;

#[cortex_m_rt::entry]
fn main() -> ! {
    unsafe { cortex_m::Peripherals::steal().SCB.enable_fpu() };

    let mut config = embassy_rp::config::Config::default();
    // Feed clk_peri straight from PLL_SYS (150 MHz) instead of clk_sys, so
    // SPI, I2C and UART keep their rates when `xpanse::power` slows clk_sys.
    config.clocks.peri_clk_src = Some(embassy_rp::clocks::PeriClkSrc::PllSys);
    let p = embassy_rp::init(config);
    info!("boot: RP235x peripherals initialized");

    let r = split_resources!(p);
    info!("boot: board resources assigned");

    unsafe {
        embedded_alloc::init!(HEAP, HEAP_SIZE);
    }
    info!("boot: {} KiB heap initialized", HEAP_SIZE / 1024);

    info!("boot: starting core 1");
    spawn_core1(
        p.CORE1,
        unsafe { &mut *core::ptr::addr_of_mut!(CORE1_STACK) },
        move || {
            // Core 1 has its own CPACR; enable its FPU as well.
            unsafe { cortex_m::Peripherals::steal().SCB.enable_fpu() };
            let executor1 = EXECUTOR1.init(Executor::new());
            executor1.run(|spawner| {
                spawner.spawn(unwrap!(app_core_task(
                    spawner,
                    r.gpio_bank_0,
                    r.gpio_bank_1,
                    r.gpio_bank_2,
                    r.gpio_bank_3,
                    r.i2c_pins,
                    r.backlight,
                    r.remaining_peris
                )))
            });
        },
    );
    info!("boot: core 1 launched");

    info!("boot: starting core 0 UI executor");
    let executor0 = EXECUTOR0.init(Executor::new());
    executor0.run(|spawner| spawner.spawn(unwrap!(ui_core_task(r.display))));
}
