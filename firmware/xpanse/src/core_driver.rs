use xpanse_api::gpio_bank::GpioBank;
use xpanse_api::registry::Registry;

use crate::Loader;
use crate::backlight::{Backlight, backlight_task};
use crate::hotplug::{SLOTS, is_slot_enabled, module_hotplug_task};
use crate::{adc::init_adc, adc_mapping, resource_split::*};
use xpanse_api::bus::allocator::BusAllocator;
use xpanse_api::interfaces::adc;
use xpanse_api::interfaces::usb::UsbPeripheral;
use xpanse_api::loader::DriverLoader;
use xpanse_api::metadata::{ModuleID, ModuleSlot};

use embassy_executor::Spawner;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Timer, with_timeout};

const MODULE_DETECTION_TIMEOUT: Duration = Duration::from_millis(100);

macro_rules! gpio_bank_from_peris {
    ($peri:expr) => {
        GpioBank::new(
            $peri.gpio0,
            $peri.gpio1,
            $peri.gpio2,
            $peri.gpio3,
            $peri.gpio4,
            $peri.gpio5,
            $peri.gpio6,
            $peri.gpio7,
            $peri.gpio8,
            $peri.gpio9,
            $peri.pwm_slice1,
            $peri.pwm_slice2,
            $peri.pwm_slice3,
        )
    };
}

static REGISTRY_HANDOFF: Signal<CriticalSectionRawMutex, Registry> = Signal::new();

pub async fn take_registry() -> Registry {
    REGISTRY_HANDOFF.wait().await
}

#[embassy_executor::task]
pub async fn app_core_task(
    spawner: Spawner,
    gpio_bank_0: GpioBankPeris0,
    gpio_bank_1: GpioBankPeris1,
    gpio_bank_2: GpioBankPeris2,
    gpio_bank_3: GpioBankPeris3,
    mut i2c_pins: I2cPinPeris,
    backlight_peris: BacklightPeris,
    remaining_peris: RemainingPeris,
) {
    defmt::info!("app_core: started on core 1");

    let gpio_bank_0 = gpio_bank_from_peris!(gpio_bank_0);
    let gpio_bank_1 = gpio_bank_from_peris!(gpio_bank_1);
    let gpio_bank_2 = gpio_bank_from_peris!(gpio_bank_2);
    let gpio_bank_3 = gpio_bank_from_peris!(gpio_bank_3);
    defmt::info!("app_core: GPIO banks initialized");

    defmt::info!("app_core: initializing module-detection ADC");
    let (module_ids, module_detection_ok) = {
        let module_adc = match init_adc(i2c_pins.sda.reborrow(), i2c_pins.scl.reborrow()).await {
            Ok(adc) => {
                defmt::info!("app_core: module-detection ADC initialized");
                Some(adc)
            }
            Err(error) => {
                defmt::error!(
                    "app_core: module-detection ADC initialization failed: {:?}",
                    error
                );
                None
            }
        };

        match module_adc {
            Some(mut module_adc) => {
                let mut ids = [None; 4];
                for (id, slot) in ids.iter_mut().zip(SLOTS) {
                    if is_slot_enabled(slot) {
                        *id = detect_module(&mut module_adc, slot).await;
                    } else {
                        defmt::warn!("app_core: {:?} is disabled, treating it as empty", slot);
                    }
                }
                (ids, true)
            }
            None => ([None; 4], false),
        }
    };

    defmt::info!("app_core: initializing internal ADC");
    adc::init_adc(remaining_peris.adc, remaining_peris.adc_temp);
    defmt::info!("app_core: internal ADC initialized");

    defmt::info!("app_core: initializing persistent storage");
    xpanse_api::storage::init_storage(remaining_peris.flash);

    defmt::info!("app_core: creating bus allocator");
    let mut bus_allocator = BusAllocator::new(
        None,
        Some(remaining_peris.spi1),
        Some(remaining_peris.i2c0),
        Some(remaining_peris.i2c1),
        Some(remaining_peris.uart0),
        Some(remaining_peris.uart1),
        xpanse_api::bus::allocator::DmaPool {
            ch0: Some(remaining_peris.dma_ch0),
            ch1: Some(remaining_peris.dma_ch1),
            ch2: Some(remaining_peris.dma_ch2),
            ch3: Some(remaining_peris.dma_ch3),
            ch4: Some(remaining_peris.dma_ch4),
            ch5: Some(remaining_peris.dma_ch5),
            ch6: Some(remaining_peris.dma_ch6),
            ch7: Some(remaining_peris.dma_ch7),
            ch8: Some(remaining_peris.dma_ch8),
            ch9: Some(remaining_peris.dma_ch9),
            ch10: Some(remaining_peris.dma_ch10),
            ch11: Some(remaining_peris.dma_ch11),
            ch12: Some(remaining_peris.dma_ch12),
            ch13: Some(remaining_peris.dma_ch13),
            ch14: Some(remaining_peris.dma_ch14),
            // DMA_CH15 is reserved for the display.
            ch15: None,
        },
        remaining_peris.pio0,
        remaining_peris.pio1,
        remaining_peris.pio2,
    );

    let mut registry = Registry::new();
    registry.register_platform::<UsbPeripheral>(remaining_peris.usb);

    defmt::info!("app_core: loading module drivers");
    Loader::load_driver_pair(
        (
            (module_ids[0], gpio_bank_0, ModuleSlot::FrontRight),
            (module_ids[1], gpio_bank_1, ModuleSlot::FrontLeft),
        ),
        &mut registry,
        &mut bus_allocator,
    )
    .await;
    Loader::load_driver_pair(
        (
            (module_ids[2], gpio_bank_2, ModuleSlot::BackRight),
            (module_ids[3], gpio_bank_3, ModuleSlot::BackLeft),
        ),
        &mut registry,
        &mut bus_allocator,
    )
    .await;

    defmt::info!("app_core: drivers loaded, starting backlight");
    let backlight = Backlight::new(backlight_peris.pin, &mut bus_allocator);
    match backlight_task(backlight) {
        Ok(token) => spawner.spawn(token),
        Err(error) => defmt::error!("app_core: failed to spawn backlight task: {:?}", error),
    }

    defmt::info!("app_core: handing registry to core 0");
    REGISTRY_HANDOFF.signal(registry);

    if module_detection_ok {
        match module_hotplug_task(i2c_pins, module_ids) {
            Ok(token) => spawner.spawn(token),
            Err(error) => defmt::error!("app_core: failed to spawn hotplug task: {:?}", error),
        }
    } else {
        // Without a working boot-time reading there is nothing reliable to
        // compare against, and resetting could loop.
        defmt::warn!("app_core: module detection failed at boot, hot-plug disabled");
    }

    // Never drop the bus allocator. embassy-rp 0.10 keeps a single PIO
    // bookkeeping state for all three PIO blocks (it is a `static` inside a
    // trait default method, which Rust shares between all implementors).
    // Dropping the allocator's unused PIO handles therefore also counts down
    // the blocks that are in use, and when the shared count reaches zero
    // embassy disconnects every pin claimed by any PIO, including the
    // backlight and PIO buses created by drivers.
    core::mem::forget(bus_allocator);
}

async fn detect_module(adc: &mut crate::adc::Adc<'_>, slot: ModuleSlot) -> Option<ModuleID> {
    defmt::info!("app_core: detecting module in {:?}", slot);

    for attempt in 1..=3 {
        match with_timeout(MODULE_DETECTION_TIMEOUT, adc_mapping::map_adc(adc, slot)).await {
            Ok(Ok(Some(id))) => {
                defmt::info!("app_core: detected module {:?} in {:?}", id, slot);
                return Some(id);
            }
            Ok(Ok(None)) => {
                defmt::info!("app_core: no module detected in {:?}", slot);
                return None;
            }
            Ok(Err(error)) => defmt::warn!(
                "app_core: module detection attempt {} failed for {:?}: {:?}",
                attempt,
                slot,
                error
            ),
            Err(_) => defmt::warn!(
                "app_core: module detection attempt {} timed out for {:?}",
                attempt,
                slot
            ),
        }
        Timer::after_millis(10).await;
    }
    defmt::error!("app_core: module detection failed for {:?}", slot);
    None
}
