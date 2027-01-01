# Changelog

## 0.1.0

First release.

- `embassy-usb-driver` 0.3 implementation for the SAMD21 USB device
  peripheral, full speed.
- Control pipe on endpoint 0; endpoints 1 to 7, IN and OUT, bulk, interrupt
  and isochronous.
- `Driver::new`, `on_interrupt`, `bind_usb_interrupt!`.
- `Driver`, `Bus` and the endpoints are `Send`: the USB task can run on an
  `InterruptExecutor` as well as the thread-mode one.
- Chip features `samd21e`, `samd21el`, `samd21g`, `samd21gl`, `samd21j`.
- Rust 1.88 or later.
- Tested on an Arduino MKR WiFi 1010 against Windows 11 with the `hil`
  bench: a composite device with two serial ports enumerates; echo of every
  size from 1 byte to 16 KiB; 256 KiB sustained at 221 KiB/s each way; 20
  closes and reopens; line coding changes.
