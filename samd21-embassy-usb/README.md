# samd21-embassy-usb

An [`embassy-usb`](https://docs.rs/embassy-usb) driver for the **SAMD21**'s
USB device peripheral.

Every `embassy-usb` class then runs on a SAMD21 board, async: a serial port,
a keyboard or gamepad, MIDI, a vendor class of your own - on the Arduino MKR
boards, Nano 33 IoT and Zero, the Adafruit Feather M0, the Seeed XIAO...

> **Tested on hardware**: an Arduino MKR WiFi 1010 against Windows 11, with
> the repository's [hardware-in-the-loop bench](https://github.com/clemkraw/samd21-embassy-rs/tree/main/hil) -
> two serial ports at once, every transfer size from 1 byte to 16 KiB, 221 KiB/s
> each way. Another board or host? [Say how it went](https://github.com/clemkraw/samd21-embassy-rs/issues).

```toml
[dependencies]
samd21-embassy-usb = { version = "0.1", features = ["samd21g"] }
embassy-usb = { version = "0.7", default-features = false, features = ["device"] }
```

```rust
samd21_embassy_usb::bind_usb_interrupt!();

// After the clocks, on the crystal:
let driver = samd21_embassy_usb::Driver::new(p.usb, &mut clocks, &mut p.pm, pins.pa24, pins.pa25);
// Then as with any embassy-usb driver: Builder::new(driver, ...), a class,
// builder.build(), and run the device and the class together.
```

A complete USB serial echo is in
[`examples/src/bin/usb_serial.rs`](https://github.com/clemkraw/samd21-embassy-rs/tree/main/examples/src/bin/usb_serial.rs).

## What you need

- **The crystal**: `GenericClockController::with_external_32kosc`. USB wants
  48 MHz within ±0.25 %, which the internal oscillator cannot hold: the device
  would enumerate some of the time, like a bad cable.
- **The `USB` interrupt**, declared in your binary by `bind_usb_interrupt!()`.
- **A critical section**, as for any Embassy application on a Cortex-M0+.

## What it does

| | |
|---|---|
| Speed | full speed, 12 Mbit/s - the SAMD21's only speed |
| Endpoints | 0 (control), and 1 to 7 usable both IN and OUT: bulk, interrupt, isochronous |
| Packet memory | 1 KB for endpoints 1 to 7, 128 bytes for endpoint 0 |
| Transfers | split into packets in software; one packet buffered per direction |

A serial port's data goes through `read_packet` and `write_packet`. When a
full packet (64 bytes) is the last one for now, follow it with a zero-length
one, `write_packet(&[])`: a full packet does not end a transfer, and Windows
does not hand its bytes to the program until something does. The
`usb_serial` example shows the pattern.

Not yet:

- **Suspend and resume are not reported.** The SAMD21's flags do not tell an
  unplugged bus from a suspended one, so reporting them would make suspend
  spurious. `remote_wakeup` returns `Unsupported` for the same reason.
- **Arduino's 1200-baud reset** belongs to a serial class, not to the driver:
  an application that wants it watches the line coding of its `CdcAcmClass`.

## Licence

MIT
