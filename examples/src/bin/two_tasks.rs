//! Two tasks on two different rhythms, sharing the one compare register.
//!
//! The LED blinks at 2 Hz from a `Ticker`; a second pin toggles every 300 ms
//! from a `Timer` - put a second LED (with its resistor) or a logic analyser
//! on it. The two periods are not multiples of each other, so the deadlines
//! interleave irregularly and the driver keeps re-arming the compare for
//! whichever comes next: this is the case a single blink never exercises.
//!
//! LED on **PA17** (Feather M0, XIAO, Nano 33 IoT, Zero) or **PA20** (Arduino
//! MKR); the second pin is **PA16**, D8 on a MKR and D11 on a Feather M0.
//! Change them below to match your board.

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
use embassy_time::{Duration, Ticker, Timer};

samd21_embassy_time::bind_rtc_interrupt!();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut p = Peripherals::take().unwrap();
    let mut clocks = GenericClockController::with_external_32kosc(
        p.gclk,
        &mut p.pm,
        &mut p.sysctrl,
        &mut p.nvmctrl,
    );
    samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);

    let pins = Pins::new(p.port);
    let led: DynPin = pins.pa17.into_push_pull_output().into(); // LED
    let other: DynPin = pins.pa16.into_push_pull_output().into(); // second pin

    spawner.spawn(blink(led).unwrap());
    spawner.spawn(toggle(other).unwrap());
}

#[embassy_executor::task]
async fn blink(mut led: DynPin) {
    let mut ticker = Ticker::every(Duration::from_millis(250));
    loop {
        let _ = led.toggle();
        ticker.next().await;
    }
}

#[embassy_executor::task]
async fn toggle(mut pin: DynPin) {
    loop {
        let _ = pin.toggle();
        Timer::after_millis(300).await;
    }
}
