# Changelog

## 0.1.0

First release.

- `embassy-time` driver on the RTC, mode 0, 32 768 Hz, 64-bit time.
- `init`, `on_interrupt`, `bind_rtc_interrupt!`, `ticks`, `uptime_ms`.
- `now()` waits for `COUNT` to synchronise - about 180 µs, a constraint of
  the chip - with interrupts enabled; arming an alarm reads `COUNT` twice.
- Deadlines of any length: up to 36 hours ahead on the compare, farther
  ones re-armed by the overflow interrupt.
- Time stays monotonic through the counter's wrap, every 36.4 hours: a read
  of `COUNT` from just before the wrap is paired with the period before it.
- Rust 1.88 or later.
- Chip features `samd21e`, `samd21el`, `samd21g`, `samd21gl`, `samd21j`.
- Tested on an Arduino MKR WiFi 1010 with the `hil` bench, under USB load:
  no second missed in 60, every period within 2 ticks (61 µs) of one second,
  the crystal +8.4 ppm against the host's clock.
