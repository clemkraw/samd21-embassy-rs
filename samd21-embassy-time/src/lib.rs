//! An [`embassy-time`] driver for the **SAMD21**, on its real-time clock.
//!
//! `atsamd-hal` runs Embassy's executor and its async peripherals, but it has
//! no `embassy-time` driver: without one, `Timer`, `Ticker`, `with_timeout`
//! and every crate built on them (`embassy-net`, `embassy-nina`...) do not
//! link. This crate is that driver, for any SAMD21 board.
//!
//! # Use
//!
//! ```toml
//! [dependencies]
//! samd21-embassy-time = "0.1"
//! embassy-time = "0.5"
//! ```
//!
//! ```ignore
//! use atsamd_hal::clock::GenericClockController;
//!
//! samd21_embassy_time::bind_rtc_interrupt!();
//!
//! #[embassy_executor::main]
//! async fn main(_spawner: embassy_executor::Spawner) {
//!     let mut p = atsamd_hal::pac::Peripherals::take().unwrap();
//!     let mut clocks = GenericClockController::with_external_32kosc(
//!         p.gclk, &mut p.pm, &mut p.sysctrl, &mut p.nvmctrl,
//!     );
//!     // Once, after the clocks, before the first .await on a timer.
//!     samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);
//!
//!     loop {
//!         embassy_time::Timer::after_millis(500).await;
//!     }
//! }
//! ```
//!
//! Three things the application provides, as with any Embassy driver on a
//! Cortex-M0+: a critical section (`cortex-m`'s `critical-section-single-core`
//! feature), `portable-atomic`'s `critical-section` feature for the executor,
//! and the chip feature of `atsamd-hal` - or this crate's own `samd21g` (and
//! siblings), which forwards it.
//!
//! # What it takes
//!
//! - **The RTC**, for good: nothing else may use it.
//! - **`GCLK1`**, which `GenericClockController` already runs at 32.768 kHz.
//!   With `with_external_32kosc` that is the crystal, and time is as accurate
//!   as the crystal. With `with_internal_32kosc` it works too, with the
//!   internal oscillator's accuracy - a few percent.
//! - **The `RTC` interrupt**, declared in your binary by
//!   [`bind_rtc_interrupt!`].
//!
//! The tick rate is **32 768 Hz**, selected by this crate: a tick is one cycle
//! of the clock, so the counter is reported as it is, with no multiplication
//! or division on a chip with no hardware divider. Resolution is 30 µs.
//!
//! # How it works
//!
//! Two functions, and the hard part is in the guarantees rather than the code.
//!
//! `now()` returns a 64-bit tick count that is **monotonic** - it may never go
//! backwards, not once, not by one tick - and that effectively never
//! overflows. The hardware counter is 32 bits, so the top 32 bits are kept in
//! software.
//!
//! `schedule_wake(at, waker)` wakes a task at a given tick. There is a single
//! compare register for any number of pending timers, so the queue is kept in
//! software and the hardware is armed only for the nearest deadline.
//! `embassy_time_queue_utils::Queue` does that part.
//!
//! ## Why mode 0
//!
//! Mode 0 gives a 32-bit counter and one compare register; mode 1 a 16-bit
//! counter and two. `atsamd-hal`'s RTIC monotonic uses mode 1, because the
//! RTIC contract makes it spend one compare on extending the counter - which
//! costs an interrupt **every second**, for ever, just to keep time.
//!
//! Here the counter is extended by the overflow interrupt instead, which
//! leaves the compare register free for alarms. The counter wraps every
//! 2³²/32768 s, or **36 hours**, so the CPU wakes to maintain the time base
//! once every day and a half rather than 86 400 times a day.
//!
//! ## The four traps, all from the register synchronisation
//!
//! The RTC runs on a 32 kHz clock and the CPU at up to 48 MHz, so every
//! register crossing between the two is synchronised, and a read of `COUNT`
//! returns the **last synchronised value**. The datasheet (DS40001882,
//! "Synchronization") puts that lag at up to two synchronisation periods of
//! five to six RTC cycles - about **twelve ticks**.
//!
//! 1. The compare matches on **equality only**. A compare armed less than
//!    twelve ticks ahead of a possibly-stale `COUNT` may already be in the
//!    past when the write lands, and then never matches - the timer would be
//!    lost for a full 36-hour wrap. Alarms are pushed past that horizon.
//! 2. Even past the horizon, the arm is **verified**: if `COUNT` may have
//!    reached the value before the write latched, the interrupt is pended by
//!    hand. A false positive costs one harmless extra pass.
//! 3. When the compare fires, `COUNT` can still read as *before* the deadline.
//!    Without waiting for it to catch up, `now()` would report a time earlier
//!    than the alarm that just rang, the queue would re-arm for the same
//!    instant, and the driver would spin. The wait is bounded: about 370 µs.
//! 4. The overflow flag, likewise, comes before `COUNT` shows the wrap. A
//!    read while the flag is up is paired with the period by its value - the
//!    top half of the range is from before the wrap. The interrupt, once it
//!    has cleared the flag and counted the wrap, waits for `COUNT` to show
//!    it before it returns, so that no read after it is from before the
//!    wrap. Otherwise the time would jump 36 hours ahead, then back.
//!
//! Trap 2's check is measured from the read the compare was computed from,
//! not by comparing the two counter values: an alarm can be armed up to 36
//! hours ahead, and past half of that a plain wrap-around comparison says
//! "passed" every time.
//!
//! None of this is guessable from the code. It follows `atsamd-hal`'s own RTIC
//! backend, which is tested on this chip.
//!
//! ## What it costs the application
//!
//! A read of `COUNT` waits about 180 µs for the synchronisation. `now()` -
//! which every `Timer` and `Ticker` calls each time it is polled - waits with
//! interrupts enabled. Arming the compare, when the nearest deadline changes,
//! holds the critical section through two reads, about 0.36 ms; the RTC
//! interrupt through four, about 0.7 ms. A peripheral served by interrupts
//! at a high rate - a UART at 115 200 baud receives a byte every 87 µs -
//! wants DMA alongside this driver.
//!
//! ## Do not set `RCONT`
//!
//! The RTC can synchronise `COUNT` continuously (`READREQ.RCONT`), which makes
//! a read a plain register access instead of a ~180 µs wait. It **hangs the
//! chip**: a new synchronisation starts as soon as the last ends, `SYNCBUSY`
//! never falls, and every wait on it lasts for ever. It does not look like a
//! hang - USB still enumerates from its interrupt - but nothing after it runs.
//!
//! [`embassy-time`]: https://docs.rs/embassy-time

#![cfg_attr(not(test), no_std)]

mod arith;

#[cfg(not(test))]
mod driver;
#[cfg(not(test))]
pub use driver::{init, on_interrupt, ticks, uptime_ms};

/// Ticks per second: one per cycle of the 32.768 kHz clock.
pub const TICK_HZ: u64 = 32_768;

/// Declares the `RTC` interrupt handler in your binary, and points it at
/// [`on_interrupt`].
///
/// ```ignore
/// samd21_embassy_time::bind_rtc_interrupt!();
/// ```
///
/// # Why a macro
///
/// A handler defined inside a library compiles, and is then left out of the
/// binary some of the time. The device crate's vector table declares a weak
/// default for every interrupt, so the symbol already looks resolved and the
/// linker never goes looking in the library for the strong one - whether it
/// does depends on the build profile. A handler compiled in the binary cannot
/// be left out.
#[macro_export]
macro_rules! bind_rtc_interrupt {
    () => {
        #[allow(non_snake_case)]
        #[unsafe(no_mangle)]
        unsafe extern "C" fn RTC() {
            $crate::on_interrupt();
        }
    };
}
