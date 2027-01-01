#!/usr/bin/env python3
"""Hardware-in-the-loop test of samd21-embassy, against a board running the
`hil` example.

    pip install pyserial
    python hil/hil.py                  # finds the board's two ports by VID:PID
    python hil/hil.py --duration 300   # a longer clock measurement

It finds the board's two serial ports, works out which is which, runs every
check while the time port keeps streaming, and prints a report: PASS or FAIL
per check, the measurements, and a summary. The exit code is 0 only if every
check passed. Paste the report into an issue or a pull request as it is.
"""

import argparse
import os
import platform
import statistics
import sys
import threading
import time

try:
    import serial
    import serial.tools.list_ports
except ImportError:
    sys.exit("pyserial is missing: pip install pyserial")

VID, PID = 0xC0DE, 0xCAFE
TICK_HZ = 32768

# Transfer sizes around every boundary the driver handles: one byte, a
# packet minus one, a packet (64), a packet plus one, several packets, and
# far more than the 64-byte buffers on either side.
ECHO_SIZES = [1, 2, 7, 8, 63, 64, 65, 127, 128, 129, 255, 256, 511, 512, 1000, 4096, 16384]

results = []

REPLUG = ("Unplug the board and plug it back in before running the test again: "
          "Windows keeps a port that failed in an error state until then.")


def report(ok, name, detail=""):
    results.append((ok, name, detail))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"  -  {detail}" if detail else ""), flush=True)


def find_ports():
    return sorted(p.device for p in serial.tools.list_ports.comports() if p.vid == VID and p.pid == PID)


def identify(ports):
    """Returns (echo_port, time_port): the time port is the one that talks
    on its own."""
    talking = []
    for device in ports:
        try:
            with serial.Serial(device, 115200, timeout=0.2) as s:
                s.reset_input_buffer()
                deadline = time.monotonic() + 2.5
                data = b""
                while time.monotonic() < deadline and b"\n" not in data:
                    data += s.read(64)
        except (serial.SerialException, OSError) as e:
            sys.exit(f"{device}: {e}\n{REPLUG}")
        talking.append(data.startswith(b"T ") or b"\nT " in data)
    if talking.count(True) != 1 or len(ports) != 2:
        sys.exit(f"expected two ports, one of them sending 'T <ticks>' lines; found {ports}, talking {talking}")
    time_port = ports[talking.index(True)]
    echo_port = ports[talking.index(False)]
    return echo_port, time_port


class TimeReader(threading.Thread):
    """Collects (host time, board ticks) pairs from the time port, and the
    latest state lines (D, B, C) the board sends after each of them."""

    def __init__(self, device):
        super().__init__(daemon=True)
        self.device = device
        self.samples = []
        self.state = {}
        self.garbage = 0
        self.error = None
        self.stop = threading.Event()

    def run(self):
        try:
            with serial.Serial(self.device, 115200, timeout=0.5) as s:
                s.reset_input_buffer()
                pending = b""
                while not self.stop.is_set():
                    # Whatever has arrived, or one byte: a line is timestamped
                    # the moment it arrives, not when a block fills up.
                    pending += s.read(s.in_waiting or 1)
                    while b"\n" in pending:
                        line, pending = pending.split(b"\n", 1)
                        host = time.monotonic()
                        line = line.strip()
                        if line.startswith(b"T ") and line[2:].isdigit():
                            self.samples.append((host, int(line[2:])))
                        elif line[:2] in (b"D ", b"B ", b"C "):
                            self.state[line[:1].decode()] = line.decode(errors="replace")
                        elif line:
                            self.garbage += 1
        except (serial.SerialException, OSError) as e:
            self.error = e


EPTYPE = {0: "off", 1: "control", 2: "iso", 3: "bulk", 4: "interrupt", 5: "dual"}
EPSTATUS = {0: "DTGLOUT", 1: "DTGLIN", 2: "CURBK", 4: "STALLRQ0", 5: "STALLRQ1", 6: "BK0RDY", 7: "BK1RDY"}
EPINTFLAG = {0: "TRCPT0", 1: "TRCPT1", 2: "TRFAIL0", 3: "TRFAIL1", 4: "RXSTP", 5: "STALL0", 6: "STALL1"}
INTFLAG = {0: "SUSPEND", 2: "SOF", 3: "EORST", 4: "WAKEUP", 5: "EORSM", 6: "UPRSM", 7: "RAMACER", 8: "LPMNYET", 9: "LPMSUSP"}


def bits(value, names):
    return " ".join(name for bit, name in names.items() if value >> bit & 1) or "-"


def pcksize(value):
    return (f"{value & 0x3FFF} B, multi {value >> 14 & 0x3FFF}, size {8 << (value >> 28 & 7)}"
            + (", auto-zlp" if value >> 31 else ""))


def board_state(reader, title):
    """Prints the board's latest state lines, raw and decoded: for a report
    that says why a check failed, not only that it did."""
    print(f"      board state {title}:")
    if reader.error:
        print(f"        the time port failed: {reader.error}")
    state = dict(reader.state)
    if not state:
        print("        none received")
        return
    for key in "DBC":
        if key in state:
            print(f"        {state[key]}")
    try:
        d = state["D"].split()
        for ep, word in enumerate(d[1:5], 1):
            cfg, status, flags = (int(word[i:i + 2], 16) for i in (0, 2, 4))
            print(f"        ep{ep}: out {EPTYPE.get(cfg & 7, cfg & 7)}, in {EPTYPE.get(cfg >> 4 & 7, cfg >> 4 & 7)}"
                  f" | status {bits(status, EPSTATUS)} | flags {bits(flags, EPINTFLAG)}")
        print(f"        intflag {bits(int(d[5], 16), INTFLAG)}")
        b = [int(w, 16) for w in state["B"].split()[1:]]
        print(f"        ep1 out bank: addr {b[0]:08x}, {pcksize(b[1])}")
        print(f"        ep2 in bank:  addr {b[2]:08x}, {pcksize(b[3])}")
        c = state["C"].split()
        print(f"        echo received {c[1]} B, sent {c[2]} B; {c[3]} USB interrupts")
    except (KeyError, IndexError, ValueError):
        pass


def echo_once(s, data, timeout=10.0):
    """Writes `data` and reads the echo back at the same time, as a real
    program would. Writing everything before reading deadlocks on a large
    transfer: the host stops collecting the echo once its own buffer is
    full, the board stops accepting data it cannot echo, and the write never
    ends."""
    failure = []

    def write():
        try:
            s.write(data)
        except (serial.SerialException, OSError) as e:
            failure.append(e)

    writer = threading.Thread(target=write, daemon=True)
    writer.start()
    received = b""
    deadline = time.monotonic() + timeout
    while len(received) < len(data) and time.monotonic() < deadline and not failure:
        received += s.read(len(data) - len(received))
    writer.join(timeout=max(0.0, deadline - time.monotonic()))
    if failure:
        raise failure[0]
    return received


def test_first_byte(device, reader):
    """One byte there and back, with timeouts on both sides: the smallest
    transfer, and the board's state before and after it."""
    board_state(reader, "before the first byte")
    detail = ""
    try:
        with serial.Serial(device, 115200, timeout=2.0, write_timeout=3.0) as s:
            s.reset_input_buffer()
            s.write(b"\x5a")
            got = s.read(1)
            detail = "" if got == b"\x5a" else f"sent 5a, got {got.hex() or 'nothing'}"
    except (serial.SerialException, OSError) as e:
        detail = f"{type(e).__name__}: {e}"
    report(not detail, "echo, first byte", detail)
    if detail:
        time.sleep(2.5)  # two more state reports from the board
        board_state(reader, "after the first byte")
    return not detail


def test_echo(device):
    with serial.Serial(device, 115200, timeout=0.5, write_timeout=10.0) as s:
        s.reset_input_buffer()
        failures = []
        for n in ECHO_SIZES:
            data = os.urandom(n)
            got = echo_once(s, data)
            if got != data:
                failures.append(f"{n} B: got {len(got)} B" + ("" if len(got) != n else ", different bytes"))
        report(not failures, "echo, every transfer size", "; ".join(failures) or f"{len(ECHO_SIZES)} sizes, 1 B to 16 KiB")

        total, chunk = 256 * 1024, 4096
        start = time.monotonic()
        intact = True
        for _ in range(total // chunk):
            data = os.urandom(chunk)
            if echo_once(s, data) != data:
                intact = False
                break
        elapsed = time.monotonic() - start
        rate = total / 1024 / elapsed if intact else 0
        report(intact, "echo, 256 KiB sustained", f"{rate:.0f} KiB/s each way" if intact else "data lost or corrupted")


def guarded(name, test, reader, *args):
    """Runs a test; an exception is a FAIL with the board's state, not the
    end of the run."""
    try:
        test(*args)
    except (serial.SerialException, OSError) as e:
        report(False, name, f"{type(e).__name__}: {e}")
        time.sleep(2.5)
        board_state(reader, f"after '{name}'")


def test_reopen(device, times=20):
    failures = 0
    for _ in range(times):
        with serial.Serial(device, 115200, timeout=0.5, write_timeout=3.0) as s:
            # Anything still on its way from an earlier test is not this
            # test's echo.
            time.sleep(0.05)
            s.reset_input_buffer()
            data = os.urandom(32)
            if echo_once(s, data, timeout=3.0) != data:
                failures += 1
    report(failures == 0, f"close and reopen the port {times} times", f"{failures} failed" if failures else "")


def test_line_coding(device):
    # Each baud rate is a SET_LINE_CODING control request with a data stage.
    failures = []
    for baud in (9600, 115200, 921600, 2000000):
        with serial.Serial(device, baud, timeout=0.5, write_timeout=3.0) as s:
            s.reset_input_buffer()
            data = os.urandom(16)
            if echo_once(s, data, timeout=3.0) != data:
                failures.append(str(baud))
    report(not failures, "line coding changes (control OUT with data)", ", ".join(failures) and "failed at " + ", ".join(failures))


def check_time(reader, duration):
    samples = reader.samples
    if len(samples) < 10:
        report(False, "time port streams", f"{len(samples)} lines in {duration:.0f} s")
        return
    report(reader.garbage == 0, "time port lines are well formed", f"{reader.garbage} malformed" if reader.garbage else f"{len(samples)} lines")

    ticks = [t for _, t in samples]
    backwards = sum(1 for a, b in zip(ticks, ticks[1:]) if b <= a)
    report(backwards == 0, "time never goes backwards", f"{backwards} times" if backwards else "")

    periods = [b - a for a, b in zip(ticks, ticks[1:])]
    missed = sum(1 for p in periods if p > 1.5 * TICK_HZ)
    worst = max(abs(p - TICK_HZ) for p in periods)
    report(missed == 0, "no second missed", f"{missed} missed" if missed else "")
    # A Ticker's deadlines are exact; what is printed is the deadline plus the
    # wake-up latency, a few ticks. 1 ms is 33 ticks.
    report(worst <= 33, "every period is 1 s to the millisecond",
           f"worst {worst} ticks off ({worst / TICK_HZ * 1e6:.0f} us), median {statistics.median(periods)}")

    # The board's clock against the PC's, by least squares over the whole run.
    hosts = [h for h, _ in samples]
    n = len(samples)
    mh, mt = sum(hosts) / n, sum(ticks) / n
    slope = sum((h - mh) * (t - mt) for h, t in samples) / sum((h - mh) ** 2 for h in hosts)
    ppm = (slope / TICK_HZ - 1) * 1e6
    # A watch crystal is within about 20-50 ppm; the host's own clock and USB
    # latency add a little. 200 ppm would be a clock that is not the crystal.
    report(abs(ppm) < 200, "board clock against the PC's", f"{ppm:+.1f} ppm over {hosts[-1] - hosts[0]:.0f} s")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--echo", help="the echo port, instead of finding it")
    parser.add_argument("--time", help="the time port, instead of finding it")
    parser.add_argument("--duration", type=float, default=60, help="seconds of clock measurement (default 60)")
    args = parser.parse_args()

    print(f"samd21-embassy HIL test - {platform.system()} {platform.release()}, Python {platform.python_version()}, pyserial {serial.VERSION}")

    if args.echo and args.time:
        echo_port, time_port = args.echo, args.time
    else:
        ports = find_ports()
        report(len(ports) == 2, "enumeration: two ports with VID:PID c0de:cafe", ", ".join(ports) or "none found")
        if len(ports) != 2:
            sys.exit(1)
        echo_port, time_port = identify(ports)
    print(f"echo port {echo_port}, time port {time_port}")

    reader = TimeReader(time_port)
    reader.start()
    start = time.monotonic()
    time.sleep(2.5)  # the board's first state reports

    # Everything on the echo port runs while the time port streams, and only
    # once one byte has made it there and back.
    if test_first_byte(echo_port, reader):
        guarded("echo", test_echo, reader, echo_port)
        guarded("close and reopen", test_reopen, reader, echo_port)
        guarded("line coding changes", test_line_coding, reader, echo_port)

    remaining = args.duration - (time.monotonic() - start)
    if remaining > 0:
        print(f"measuring the clock for {remaining:.0f} s more...", flush=True)
        time.sleep(remaining)
    reader.stop.set()
    reader.join()
    check_time(reader, time.monotonic() - start)

    failed = [name for ok, name, _ in results if not ok]
    print()
    print(f"{len(results) - len(failed)}/{len(results)} checks passed" + (": FAILED " + ", ".join(failed) if failed else ""))
    if failed:
        print(REPLUG)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
