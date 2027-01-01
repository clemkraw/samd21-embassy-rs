# samd21-embassy-time

An [`embassy-time`](https://docs.rs/embassy-time) driver for the **SAMD21**, on
its real-time clock.

`atsamd-hal` runs Embassy's executor and its async peripherals, but has no
`embassy-time` driver. Without one, `Timer`, `Ticker`, `with_timeout` and every
crate built on them do not link. This crate is that driver, for any SAMD21
board: Arduino MKR, Nano 33 IoT and Zero, Adafruit Feather M0, Seeed XIAO...

```toml
[dependencies]
samd21-embassy-time = { version = "0.1", features = ["samd21g"] }
embassy-time = "0.5"
```

```rust
samd21_embassy_time::bind_rtc_interrupt!();

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
  let mut p = atsamd_hal::pac::Peripherals::take().unwrap();
  let mut clocks = atsamd_hal::clock::GenericClockController::with_external_32kosc(
    p.gclk, &mut p.pm, &mut p.sysctrl, &mut p.nvmctrl,
  );
  samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);

  loop {
    embassy_time::Timer::after_millis(500).await;
  }
}
```

## What you need

- **One chip feature**, matching your SAMD21: `samd21e`, `samd21el`,
  `samd21g`, `samd21gl` or `samd21j`. It is forwarded to `atsamd-hal`; if your
  board crate already selects the chip, you need none.
- **A critical section** and **`portable-atomic`'s `critical-section`
  feature**, as for any Embassy application on a Cortex-M0+:

  ```toml
  cortex-m = { version = "0.7", features = ["critical-section-single-core"] }
  portable-atomic = { version = "1", default-features = false, features = ["critical-section"] }
  ```

The driver takes the **RTC** for good, **GCLK1** (already at 32.768 kHz with
`GenericClockController`) and the **`RTC` interrupt**, declared in your binary
by `bind_rtc_interrupt!()`.

## Properties

| | |
|---|---|
| Tick rate | 32 768 Hz, one tick per cycle of the 32.768 kHz clock; 30 µs resolution |
| Accuracy | the crystal's with `with_external_32kosc`; a few percent on the internal oscillator |
| Range | 64 bits: the 32-bit counter, extended in software |
| Wake-ups to keep time | one every 36 hours, on counter overflow |
| Cost of a time read | ~180 µs: the RTC's clock-domain synchronisation, with interrupts enabled |
| Interrupts masked | ~0.36 ms when the nearest deadline changes (two reads); ~0.7 ms in the RTC interrupt (four reads) |
| Longest deadline | any: beyond 36 hours, the overflow interrupt re-arms it |

The documentation explains the four traps of the RTC's register
synchronisation and how each is handled, and the one optimisation (`RCONT`)
that hangs the chip.

Masked interrupts matter to a peripheral served by interrupts at a high
rate: a UART at 115 200 baud receives a byte every 87 µs. There, use DMA, or
a lower rate.

## Validated

With the repository's hardware-in-the-loop bench, on an Arduino MKR WiFi
1010 under USB load: no second missed in 60, every period within 2 ticks
(61 µs) of one second, the crystal +8.4 ppm against the host's clock.

On the four Arduino MKR WiFi 1010 boards of a student arcade cabinet:
70 s and 280 deadlines with 3 ticks of accumulated error; 24 consecutive
1.5 s periods of exactly 49 152 ticks with two timers interleaving.

Deadlines of 18 to 36 hours are covered by the tests on the PC, not yet by
a run that long on a board.

Used it on another board? Say so in an issue - working or not.

## Examples

[`examples/`](https://github.com/clemkraw/samd21-embassy-rs/tree/main/examples)
in the repository: `blinky` and `two_tasks`, for any SAMD21G18A board.

## Licence

MIT
