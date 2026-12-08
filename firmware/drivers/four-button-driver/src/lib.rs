#![no_std]

use xpanse_api::{
    bus::allocator::BusAllocator,
    driver::{Driver, DriverError, DriverMeta},
    gpio_bank::{BankPins, GpioBank},
    interfaces::buttons::{Down, Left, Right, Up, pin_button},
    metadata::{ModuleDetectResistor, ModuleID, ModuleSlot},
    registry::Registry,
};

pub struct FourButtonDriver;

impl DriverMeta for FourButtonDriver {
    const ID: ModuleID = ModuleID {
        md0: ModuleDetectResistor::R1K5,
        md1: ModuleDetectResistor::R1K6,
    };
}

impl<G: BankPins> Driver<G> for FourButtonDriver {
    async fn create(
        gpio_bank: GpioBank<G>,
        slot: ModuleSlot,
        registry: &mut Registry,
        bus_allocator: &mut BusAllocator,
    ) -> Result<(), DriverError> {
        let button_down_pin = gpio_bank.gpio1;
        let button_right_pin = gpio_bank.gpio0;
        let button_left_pin = gpio_bank.gpio2;
        let button_up_pin = gpio_bank.gpio3;

        registry.register(
            slot,
            FourButtonDriver::ID,
            pin_button::<Down>(button_down_pin.into()),
        );
        registry.register(
            slot,
            FourButtonDriver::ID,
            pin_button::<Right>(button_right_pin.into()),
        );
        registry.register(
            slot,
            FourButtonDriver::ID,
            pin_button::<Left>(button_left_pin.into()),
        );
        registry.register(
            slot,
            FourButtonDriver::ID,
            pin_button::<Up>(button_up_pin.into()),
        );

        let _ = bus_allocator;

        Ok(())
    }
}
