# Hardware-in-the-loop test

What the PC tests cannot reach - the registers, the USB peripheral, the
crystal - checked on a real board, by a script, with a report to paste.

## Run it

```bash
# 1 · build the test firmware for a SAMD21G18A board with an 8 KB bootloader
cargo build --release -p samd21-embassy-examples --bin hil
rust-objcopy -O binary target/thumbv6m-none-eabi/release/hil hil.bin

# 2 · double-tap the board's reset button, then flash it (the bootloader's port)
bossac -i -d --port=COM7 -U true -i -e -w -v hil.bin -R

# 3 · run the checks, about a minute
pip install pyserial
python hil/hil.py
```

The board comes back as a composite device with two serial ports, VID:PID
`c0de:cafe`. The script finds them, tells them apart, and prints one line per
check and a summary; it exits with 0 only if every check passed.

Once a second, the time port also sends the state of the USB hardware: the
registers of endpoints 1 to 4, the echo port's bank descriptors, and
counters. When a check fails, the script prints that state, decoded, under
the failure.

The LED (PA20, the MKR boards' LED; `LED_PIN` in `hil.rs` for others) says
what the processor is doing when the USB cannot:

| LED | Meaning |
|---|---|
| one toggle a second | the firmware runs |
| about 5 blinks a second | a panic |
| a fast flicker | a HardFault |
| frozen, on or off | a hang: the executor no longer runs |

## What it checks

| Check | What it proves |
|---|---|
| enumeration | descriptors, addressing, configuration: the control pipe |
| echo, every transfer size | 1 B to 16 KiB, around every packet boundary: bulk IN and OUT, short packets, multi-packet transfers |
| echo, 256 KiB sustained | no loss or corruption under load, and the throughput |
| close and reopen, 20 times | the class's connection state, over and over |
| line coding changes | control requests with an OUT data stage |
| time: well formed, never backwards, no second missed | the time driver under USB interrupt load |
| every period is 1 s to the millisecond | the timer queue and the alarm path |
| board clock against the PC's | the crystal, in ppm; a watch crystal is within about 20-50 |

Everything on the echo port runs while the time port streams: two classes,
five endpoints and the timer at once.

## Also by hand

- **Unplug and replug** the board three times: both ports come back each time,
  and the script passes again. This is the bus-reset path.
- **Windows**: the Device Manager shows both ports without a warning sign.

## If it fails

- **No port at all**: the firmware did not start, or the cable carries no
  data. A double-tap brings the bootloader back, whatever was flashed.
- **Windows, `ClearCommError failed` or `PermissionError` on a port**: a
  port that failed stays in an error state until the board is unplugged.
  Replug it, then rerun.
- **Linux, random bytes in the echo**: ModemManager probes new serial ports;
  stop it (`sudo systemctl stop ModemManager`) and rerun.
- Anything else: open an issue with the whole report, what the LED does, the
  board and the operating system.
