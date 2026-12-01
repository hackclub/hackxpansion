//! Module hot-plug detection.
//!
//! Drivers are only loaded at boot, so after a module is plugged in or pulled
//! out the console resets to detect modules and load drivers again. The
//! module-detect ADC is sampled periodically and compared with the modules
//! found at boot. A reset only happens after the same changed reading has been
//! seen several times in a row, so contact bounce while a module is being
//! inserted, ADC noise, or a failed read cannot reset the console.

use embassy_time::{Duration, Timer, with_timeout};
use xpanse_api::metadata::{ModuleID, ModuleSlot};

use crate::{adc::init_adc, adc_mapping, resource_split::I2cPinPeris};

/// Time between module-detect samples.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Consecutive identical samples that must differ from the boot state before
/// resetting (4 x 50 ms = 200 ms of a stable new configuration).
const CONFIRMATION_SAMPLES: u8 = 4;
/// Timeout for reading one slot's two module-detect channels.
const READ_TIMEOUT: Duration = Duration::from_millis(100);
/// Delay before retrying when the ADC cannot be initialized.
const INIT_RETRY: Duration = Duration::from_secs(1);

/// Detected modules, in the order front right, front left, back right, back
/// left.
pub type ModuleIds = [Option<ModuleID>; 4];

/// Module slots, in the same order as [`ModuleIds`].
pub const SLOTS: [ModuleSlot; 4] = [
    ModuleSlot::FrontRight,
    ModuleSlot::FrontLeft,
    ModuleSlot::BackRight,
    ModuleSlot::BackLeft,
];

/// Slots that are never detected at boot or watched for hot-plug. A module in
/// one of them is treated as absent.
// TEMPORARY: on the first prototype boards the back slots' module-detect
// lines have no pull-downs, so empty slots float and cause false resets.
pub const DISABLED_SLOTS: &[ModuleSlot] = &[ModuleSlot::BackRight, ModuleSlot::BackLeft];

/// Whether `slot` is detected at boot and watched for hot-plug.
pub fn is_slot_enabled(slot: ModuleSlot) -> bool {
    !DISABLED_SLOTS.contains(&slot)
}

/// Watches the module slots and resets the console when the set of plugged-in
/// modules changes from `boot_ids`, the modules drivers were loaded for.
#[embassy_executor::task]
pub async fn module_hotplug_task(mut i2c_pins: I2cPinPeris, boot_ids: ModuleIds) {
    let mut adc = loop {
        match init_adc(i2c_pins.sda.reborrow(), i2c_pins.scl.reborrow()).await {
            Ok(adc) => break adc,
            Err(error) => {
                defmt::warn!("hotplug: module-detect ADC init failed: {:?}", error);
                Timer::after(INIT_RETRY).await;
            }
        }
    };
    defmt::info!("hotplug: watching module slots");

    let mut candidate: Option<ModuleIds> = None;
    let mut confirmations: u8 = 0;

    loop {
        Timer::after(POLL_INTERVAL).await;

        let Some(sample) = read_slots(&mut adc).await else {
            // A failed read says nothing about the modules; start over.
            candidate = None;
            confirmations = 0;
            continue;
        };

        if sample == boot_ids {
            candidate = None;
            confirmations = 0;
            continue;
        }

        if candidate == Some(sample) {
            confirmations += 1;
        } else {
            candidate = Some(sample);
            confirmations = 1;
        }

        if confirmations >= CONFIRMATION_SAMPLES {
            defmt::info!(
                "hotplug: modules changed from {:?} to {:?}, resetting",
                boot_ids,
                sample
            );
            xpanse_api::system::reset();
        }
    }
}

/// Reads all four slots. Returns `None` if any read fails or times out.
async fn read_slots(adc: &mut crate::adc::Adc<'_>) -> Option<ModuleIds> {
    let mut ids = [None; 4];
    for (id, slot) in ids.iter_mut().zip(SLOTS) {
        if !is_slot_enabled(slot) {
            continue;
        }
        match with_timeout(READ_TIMEOUT, adc_mapping::map_adc(adc, slot)).await {
            Ok(Ok(reading)) => *id = reading,
            Ok(Err(error)) => {
                defmt::debug!("hotplug: read failed for {:?}: {:?}", slot, error);
                return None;
            }
            Err(_) => {
                defmt::debug!("hotplug: read timed out for {:?}", slot);
                return None;
            }
        }
    }
    Some(ids)
}
