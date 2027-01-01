<div align="center">
  <h1 align="center">samd21-embassy</h1>
  <p align="center">
    <strong>Embassy support for the SAMD21 microcontroller</strong>
  </p>
  <p align="center">
    <em>An embassy-time driver and an embassy-usb driver, for any SAMD21 board.</em>
  </p>
  <p align="center">
    <a href="#why">Why</a> •
    <a href="#how-it-works">How it works</a> •
    <a href="#install">Install</a> •
    <a href="#quick-start">Quick start</a> •
    <a href="#usage">Usage</a> •
    <a href="#validation">Validation</a> •
    <a href="#scope-and-limitations">Scope</a>
  </p>
  <p align="center">
    <img src="https://img.shields.io/badge/language-Rust_2024-orange?style=flat-square&logo=rust&logoColor=white" alt="Rust">
    <img src="https://img.shields.io/badge/runtime-Embassy-blue?style=flat-square" alt="Embassy">
    <img src="https://img.shields.io/badge/chip-SAMD21_(Cortex--M0%2B)-blueviolet?style=flat-square" alt="SAMD21">
    <img src="https://img.shields.io/badge/license-MIT-lightgrey?style=flat-square&logo=opensourceinitiative&logoColor=white" alt="License">
    <a href="https://crates.io/crates/samd21-embassy-time"><img src="https://img.shields.io/crates/v/samd21-embassy-time?style=flat-square&cacheSeconds=3600&label=samd21-embassy-time" alt="samd21-embassy-time on crates.io"></a>
    <a href="https://crates.io/crates/samd21-embassy-usb"><img src="https://img.shields.io/crates/v/samd21-embassy-usb?style=flat-square&cacheSeconds=3600&label=samd21-embassy-usb" alt="samd21-embassy-usb on crates.io"></a>
  </p>
</div>

> **Two independent crates on `atsamd-hal`, for any SAMD21 board** - Arduino MKR, Nano 33 IoT and Zero, Adafruit Feather M0, Seeed XIAO. No C, no Arduino core, no operating system.

---

## Why

`atsamd-hal` already runs Embassy's executor and its async peripherals on the SAMD21. What it does not have is what most Embassy applications are built on:

- **Time.** Without an `embassy-time` driver, `Timer`, `Ticker` and `with_timeout` do not link, and neither does any crate built on them - `embassy-net`, `embassy-nina`, most async drivers. `atsamd-hal`'s RTC module says it is meant to be the basis for one; one is proposed there ([atsamd#825](https://github.com/atsamd-rs/atsamd/pull/825)), not merged yet, and none is published.
- **USB.** `atsamd-hal`'s USB support is `usb-device`, a polled, synchronous stack. The `embassy-usb` classes - serial ports, HID, MIDI, and the async code around them - need an `embassy-usb-driver` implementation, and there is none for the SAMD21.

This repository provides both, one crate each.

## How it works

```
  ┌──────────────────────────────┐     ┌──────────────────────────────┐
  │  your application            │     │  embassy-usb classes         │
  │  Timer · Ticker · timeouts   │     │  serial · HID · MIDI · ...   │
  └──────────────┬───────────────┘     └──────────────┬───────────────┘
                 ▼                                    ▼
  ┌──────────────────────────────┐     ┌──────────────────────────────┐
  │  samd21-embassy-time         │     │  samd21-embassy-usb          │
  │  embassy-time-driver         │     │  embassy-usb-driver 0.3      │
  └──────────────┬───────────────┘     └──────────────┬───────────────┘
                 ▼                                    ▼
  ┌──────────────────────────────┐     ┌──────────────────────────────┐
  │  RTC, mode 0                 │     │  USB device peripheral       │
  │  32-bit counter at 32.768 kHz│     │  DMA, descriptor table       │
  └──────────────────────────────┘     └──────────────────────────────┘
                  atsamd-hal 0.23 · SAMD21 · Cortex-M0+
```

### The time driver

The RTC counts the 32.768 kHz crystal in mode 0: a 32-bit counter and one compare register. A tick is one cycle of the clock - 32 768 a second, 30 µs - so the counter is reported as it is, with no multiplication or division on a core with no hardware divider.

- **64-bit time.** The counter wraps every 36 hours; its overflow interrupt extends it in software. The CPU wakes once every day and a half to keep time, not once a second as a mode-1 design would.
- **One compare, any number of timers.** `embassy-time-queue-utils` keeps the timers; the hardware is armed only for the nearest.
- **The clock-domain traps, handled.** The RTC's registers cross from 32 kHz to 48 MHz, and a read returns a value up to twelve ticks old. An alarm armed too close is pushed past that horizon, verified after it latches, and waited on when it fires, so that time never reads earlier than the alarm that rang. The crate documentation explains each, and the one optimisation (`RCONT`) that hangs the chip.

### The USB driver

The USB interrupt does no USB work: it switches off the interrupt sources that fired and wakes whoever waits on them. The waiting futures read the flags, do the work, and switch the sources back on. Nothing is lost in between - the flags stay set until a future clears them.

- **Endpoint 0** carries the control pipe: SETUP packets come out of `Bus::poll`, a new SETUP or a bus reset aborts the request in progress, and the status stages are the driver's.
- **Endpoints 1 to 7**, each usable IN and OUT: bulk, interrupt, isochronous. Transfers are split into packets in software, one packet buffered per direction.
- **The register sequences** follow `atsamd-hal`'s `usb-device` driver, which is in wide use; the contract follows `embassy-usb-driver` 0.3 to the letter.

## Install

```toml
[dependencies]
samd21-embassy-time = { version = "0.1", features = ["samd21g"] }
samd21-embassy-usb = { version = "0.1", features = ["samd21g"] }

embassy-executor = { version = "0.10", features = ["platform-cortex-m", "executor-thread"] }
embassy-time = "0.5"
embassy-usb = { version = "0.7", default-features = false, features = ["device"] }

# What every Embassy application on a Cortex-M0+ needs:
cortex-m = { version = "0.7", features = ["critical-section-single-core"] }
portable-atomic = { version = "1", default-features = false, features = ["critical-section"] }
```

The chip feature - `samd21e`, `samd21el`, `samd21g`, `samd21gl` or `samd21j` - is forwarded to `atsamd-hal`. If your board crate already selects the chip, you need none.

## Quick start

```bash
# 0 · the target, once
rustup target add thumbv6m-none-eabi

# 1 · build an example for a SAMD21G18A board with an 8 KB bootloader
cargo build --release -p samd21-embassy-examples --bin blinky

# 2 · make it a raw binary, double-tap the board's reset button, and flash it
rust-objcopy -O binary target/thumbv6m-none-eabi/release/blinky blinky.bin
bossac -i -d --port=COM7 -U true -i -e -w -v blinky.bin -R

# 3 · the USB driver: a serial port that echoes what you type
cargo build --release -p samd21-embassy-examples --bin usb_serial
```

In your own code, each driver is three lines: declare its interrupt, start it after the clocks, use it.

```rust
samd21_embassy_time::bind_rtc_interrupt!();
samd21_embassy_usb::bind_usb_interrupt!();

// after GenericClockController::with_external_32kosc(...)
samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);
let driver = samd21_embassy_usb::Driver::new(p.usb, &mut clocks, &mut p.pm, pins.pa24, pins.pa25);

embassy_time::Timer::after_millis(500).await;
// driver -> embassy_usb::Builder::new(driver, ...), as with any embassy-usb driver
```

## Usage

| Crate | What | Status |
|---|---|---|
| [`samd21-embassy-time`](samd21-embassy-time) | `embassy-time` driver on the RTC: `Timer`, `Ticker`, `with_timeout` | 0.1, tested on hardware |
| [`samd21-embassy-usb`](samd21-embassy-usb) | `embassy-usb` driver: async serial ports, HID, MIDI, any class | 0.1, tested on hardware |

| Example | Shows |
|---|---|
| [`blinky`](examples/src/bin/blinky.rs) | one task, `Timer::after` |
| [`two_tasks`](examples/src/bin/two_tasks.rs) | two tasks on interleaving rhythms: the case that exercises the timer queue |
| [`usb_serial`](examples/src/bin/usb_serial.rs) | a USB serial port that echoes what it receives, with `embassy-usb` |
| [`hil`](examples/src/bin/hil.rs) | the hardware-in-the-loop test firmware, driven by [`hil/hil.py`](hil) |

The examples run on any SAMD21G18A board with an 8 KB bootloader. The LED pin is at the top of each file: **PA17** on the Feather M0, XIAO, Nano 33 IoT and Zero, **PA20** on the Arduino MKR boards.

Each crate's documentation (`cargo doc --open`, or docs.rs once published) has its setup, what it takes from the chip, and how it works.

## Validation

- **Both crates pass the hardware-in-the-loop bench** ([`hil`](hil)) on an Arduino MKR WiFi 1010 against Windows 11, 11 checks out of 11:

  | Check | Result |
    |---|---|
  | enumeration | a composite device with two serial ports |
  | echo, every transfer size | 1 byte to 16 KiB, around every packet boundary |
  | echo, 256 KiB sustained | 221 KiB/s each way, intact |
  | close and reopen, line coding | 20 reopens; 9600 to 2 000 000 baud |
  | time, under that USB load | no second missed in 60; every period within 2 ticks (61 µs) |
  | the crystal against the host's clock | +8.4 ppm |

- **`samd21-embassy-time` also runs in production**, on the four Arduino MKR WiFi 1010 boards of a student arcade cabinet: 70 s and 280 deadlines with 3 ticks of accumulated error; 24 consecutive 1.5 s periods of exactly 49 152 ticks, with two timers interleaving.
- **One board and one host so far.** Another board, or Linux and macOS, is the most useful report there is: run `hil/hil.py` and paste the output in an issue.
- **What needs no board is tested on the PC.** The wrap-around arithmetic of the time driver and the packet splitting of the USB driver are kept apart from the registers: `cargo test-pc` runs them, 19 tests.
- **Every chip variant builds.** CI builds both crates for the five SAMD21 variants, the examples linked for the chip, Clippy and the documentation with warnings denied, and the minimum supported Rust version.

## Scope and limitations

- **SAMD21 only.** The SAMD51's RTC and USB differ; the SAMD11 is not covered.
- **The time driver masks interrupts while it arms the RTC:** about 0.36 ms when the nearest deadline changes, 0.7 ms in the RTC interrupt, because a read of the RTC's counter waits ~180 µs for its clock domain. `now()` waits with interrupts enabled. A UART at 115 200 baud receives a byte every 87 µs: served by interrupts, it wants DMA alongside.
- **The time driver takes the RTC for good,** and `GCLK1`, which `GenericClockController` already runs at 32.768 kHz. Time is as accurate as the crystal with `with_external_32kosc`, a few percent off on the internal oscillator.
- **USB is full speed only,** 12 Mbit/s: the SAMD21's only speed. It needs the crystal too: USB wants 48 MHz within ±0.25 %.
- **USB suspend and resume are not reported.** The SAMD21's flags do not tell an unplugged bus from a suspended one, so reporting them would make suspend spurious; `remote_wakeup` returns `Unsupported` for the same reason.
- **USB packet memory is 1 KB** for endpoints 1 to 7, plus 128 bytes for endpoint 0: a serial port and a HID interface with room to spare. An allocation beyond it fails with `EndpointAllocError`.
- **Arduino's 1200-baud reset** belongs to a serial class, not to a USB driver: an application that wants it watches its `CdcAcmClass`'s line coding.

## Repository layout

| Path | Contents |
|---|---|
| [`samd21-embassy-time`](samd21-embassy-time) | The time driver: `lib.rs` the documentation and the API, `driver.rs` the registers and the driver, built for the chip only, `arith.rs` the arithmetic, tested on the PC |
| [`samd21-embassy-usb`](samd21-embassy-usb) | The USB driver: `lib.rs` the driver and endpoint allocation, `bus.rs` the bus and endpoint 0, `endpoint.rs` endpoints 1-7, `hw.rs` registers, descriptor table and interrupt, `packet.rs` the packet logic, tested on the PC |
| [`examples`](examples) | Programs for the board, in a crate of their own that is never published, so that their dependencies - the executor, `embassy-usb`, a memory map - never reach the crates' users |
| [`hil`](hil) | The hardware-in-the-loop test: a script that checks a board running the `hil` example, and prints a report |
| [`.cargo/config.toml`](.cargo/config.toml) | The chip as default target, the linker script, and `cargo test-pc` and `cargo clippy-pc` |

## Building and testing

```bash
rustup target add thumbv6m-none-eabi
cargo build --release --workspace                          # both crates and the examples, for the chip
cargo test-pc                                              # the logic that needs no board, on the PC
cargo clippy --workspace -- -D warnings && cargo clippy-pc
```

No C toolchain, no Arduino core. Continuous integration checks formatting, builds every chip variant and the examples, runs Clippy, the tests and the documentation with warnings denied, and builds with the minimum supported Rust version, 1.88: `heapless` 0.9.4, under `embassy-time-queue-utils` and `embassy-sync`, needs it. Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

## Related work

[`atsamd-hal`](https://github.com/atsamd-rs/atsamd) is what both crates sit on: it runs Embassy's executor and async peripherals on the SAMD21, has an RTIC monotonic on the RTC, and a `usb-device` driver whose register sequences the USB driver follows. Both crates are written to be proposed there; if they are merged, these will point to it.

[atsamd#825](https://github.com/atsamd-rs/atsamd/pull/825), opened in March 2025, is an `embassy-time` driver inside `atsamd-hal`: the same RTC, mode 0, at 32.768 kHz. A reviewer ran it on a Metro M0 (SAMD21) and a PyGamer (SAMD51). Its review raises the two points `samd21-embassy-time` is built around: a compare written while the counter passes it, and 32-bit time, which could stall a task near 36 hours. This crate handles both - the synchronisation horizon and the check after arming, and a 64-bit time base extended by the overflow interrupt - and can be used today, without waiting for a merge. The aim is to join that work upstream, not to compete with it.

The [Embassy](https://github.com/embassy-rs/embassy) HALs for the RP2040, STM32 and nRF each provide their own time and USB drivers; `embassy-usb-synopsys-otg` was the reference for the 0.3 driver contract.

## License

MIT. See [LICENSE](LICENSE).

## Author

Clément Krawiec.

samd21-embassy was developed with the help of Claude, Anthropic's AI assistant, used through the Claude app ([claude.ai](https://claude.ai)) rather than Claude Code.
