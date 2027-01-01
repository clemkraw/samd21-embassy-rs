//! The onboard LED, blinking from an async task at 2 Hz.
//!
//! The LED is on **PA17** on the Feather M0, the XIAO, the Nano 33 IoT and
//! the Arduino Zero, and on **PA20** on the Arduino MKR boards: change
//! `LED` below to match yours.

#![no_std]
#![no_main]

use panic_halt as _;
// Linked for its `critical-section` feature: the executor needs
// compare-and-swap, which the Cortex-M0+ does not have.
use portable_atomic as _;

use atsamd_hal::clock::GenericClockController;
use atsamd_hal::ehal::digital::StatefulOutputPin;
use atsamd_hal::gpio::{DynPin, Pins};
use atsamd_hal::pac::Peripherals;
use embassy_executor::Spawner;
use embassy_time::Timer;

samd21_embassy_time::bind_rtc_interrupt!();

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut p = Peripherals::take().unwrap();
    let mut clocks = GenericClockController::with_external_32kosc(
        p.gclk,
        &mut p.pm,
        &mut p.sysctrl,
        &mut p.nvmctrl,
    );
    samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);

    let pins = Pins::new(p.port);
    let mut led: DynPin = pins.pa17.into_push_pull_output().into(); // LED

    loop {
        let _ = led.toggle();
        Timer::after_millis(250).await;
    }
}
