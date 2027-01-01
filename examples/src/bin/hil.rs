//! The hardware-in-the-loop test firmware: both crates at once, exercised
//! by `hil/hil.py` on the PC.
//!
//! The board enumerates as a composite device with two USB serial ports:
//!
//! - **the echo port** sends back every byte it receives. The script checks
//!   transfers of every awkward size - 1 byte, exactly one packet, one byte
//!   over, many packets - throughput, reopening, and line-coding changes.
//! - **the time port** sends `T <ticks>` once a second, from an Embassy
//!   `Ticker`, followed by the state of the USB hardware: the registers of
//!   endpoints 1 to 4 (`D`), the echo port's bank descriptors (`B`), and
//!   counters (`C`). A failure on the echo port comes with the state of the
//!   hardware at that moment.
//!
//! The LED says what the processor is doing, where the USB cannot:
//!
//! | LED | Meaning |
//! |---|---|
//! | one toggle a second | running |
//! | about 5 blinks a second | a panic |
//! | a fast flicker | a HardFault |
//! | frozen, on or off | a hang: the executor no longer runs |
//!
//! The LED is **PA20** on the Arduino MKR boards; set `LED_PIN` to 17 on the
//! Feather M0, XIAO, Nano 33 IoT and Zero.
//!
//! The test VID/PID (0xC0DE:0xCAFE) is for a bench, not for a product. Flash
//! it by double-tapping reset first: this firmware does not implement
//! Arduino's 1200-baud reset.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};

// Linked for its `critical-section` feature: the executor needs
// compare-and-swap, which the Cortex-M0+ does not have.
use portable_atomic as _;

use atsamd_hal::clock::GenericClockController;
use atsamd_hal::gpio::Pins;
use atsamd_hal::pac::{self, Peripherals};
use cortex_m_rt::{ExceptionFrame, exception};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_futures::yield_now;
use embassy_time::{Duration, Ticker, Timer};
use embassy_usb::class::cdc_acm::device::{self as cdc_acm, CdcAcmClass};
use embassy_usb::driver::EndpointError;
use embassy_usb::{Builder, Config, UsbDevice};
use samd21_embassy_usb::Driver;
use static_cell::StaticCell;

samd21_embassy_time::bind_rtc_interrupt!();

/// The onboard LED, on port A: 20 on an Arduino MKR, 17 on most other boards.
const LED_PIN: u32 = 20;

static USB_INTERRUPTS: AtomicU32 = AtomicU32::new(0);
static ECHO_RECEIVED: AtomicU32 = AtomicU32::new(0);
static ECHO_SENT: AtomicU32 = AtomicU32::new(0);

/// Adds to a counter with a plain load and store: the Cortex-M0+ has no
/// atomic read-modify-write, and each counter has a single writer.
fn add(counter: &AtomicU32, n: u32) {
    counter.store(
        counter.load(Ordering::Relaxed).wrapping_add(n),
        Ordering::Relaxed,
    );
}

/// The USB handler, declared by hand rather than with `bind_usb_interrupt!`
/// so that it can count.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
unsafe extern "C" fn USB() {
    add(&USB_INTERRUPTS, 1);
    samd21_embassy_usb::on_interrupt();
}

fn led_output() {
    // SAFETY: DIRSET and OUTTGL are write-one-to-act registers: they touch
    // the LED's pin and no other, whatever else owns the port.
    unsafe {
        (*pac::Port::ptr())
            .dirset(0)
            .write(|w| w.bits(1 << LED_PIN))
    };
}

fn led_toggle() {
    // SAFETY: as above.
    unsafe {
        (*pac::Port::ptr())
            .outtgl(0)
            .write(|w| w.bits(1 << LED_PIN))
    };
}

/// Blinks for ever, with nothing but the core: for the panic and fault
/// handlers, where nothing else can be trusted.
fn blink_forever(half_period_cycles: u32) -> ! {
    led_output();
    loop {
        led_toggle();
        cortex_m::asm::delay(half_period_cycles);
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // About 5 blinks a second at 48 MHz.
    blink_forever(4_800_000)
}

#[exception]
unsafe fn HardFault(_: &ExceptionFrame) -> ! {
    // A flicker, about 20 blinks a second.
    blink_forever(1_200_000)
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut p = Peripherals::take().unwrap();
    // The crystal: USB needs 48 MHz within 0.25 %, and the time test
    // measures the crystal's accuracy.
    let mut clocks = GenericClockController::with_external_32kosc(
        p.gclk,
        &mut p.pm,
        &mut p.sysctrl,
        &mut p.nvmctrl,
    );
    samd21_embassy_time::init(&mut clocks, &mut p.pm, p.rtc);
    let pins = Pins::new(p.port);
    let driver = Driver::new(p.usb, &mut clocks, &mut p.pm, pins.pa24, pins.pa25);
    led_output();

    let mut config = Config::new(0xc0de, 0xcafe);
    config.manufacturer = Some("samd21-embassy");
    config.product = Some("samd21-embassy HIL test");
    config.serial_number = Some("hil");
    config.max_packet_size_0 = 64;
    // Two serial ports: each is two interfaces that the host must keep
    // together, which an interface association descriptor says. A device
    // with them announces it in its class, or Windows binds the halves
    // separately.
    config.composite_with_iads = true;
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;

    // Each role is its own task, as in a real application: a task is polled
    // only when what it waits for happens, so USB traffic never makes the
    // timers' tasks run, and the reverse. Tasks live for ever, hence the
    // statics.
    static CONFIG_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
    static MSOS_DESCRIPTOR: StaticCell<[u8; 256]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static ECHO_STATE: StaticCell<cdc_acm::State<'static>> = StaticCell::new();
    static TIME_STATE: StaticCell<cdc_acm::State<'static>> = StaticCell::new();

    let mut builder = Builder::new(
        driver,
        config,
        CONFIG_DESCRIPTOR.init([0; 256]),
        BOS_DESCRIPTOR.init([0; 256]),
        MSOS_DESCRIPTOR.init([0; 256]),
        CONTROL_BUF.init([0; 64]),
    );
    let echo_port = CdcAcmClass::new(
        &mut builder,
        ECHO_STATE.init(cdc_acm::State::new()),
        cdc_acm::Config::new(),
    );
    let time_port = CdcAcmClass::new(
        &mut builder,
        TIME_STATE.init(cdc_acm::State::new()),
        cdc_acm::Config::new(),
    );
    let usb = builder.build();

    spawner.spawn(usb_task(usb).unwrap());
    spawner.spawn(echo_task(echo_port).unwrap());
    spawner.spawn(time_task(time_port).unwrap());
    spawner.spawn(heartbeat_task().unwrap());
}

type Usb = UsbDevice<'static, Driver<'static>>;
type Port = CdcAcmClass<'static, Driver<'static>>;

#[embassy_executor::task]
async fn usb_task(mut usb: Usb) -> ! {
    usb.run().await
}

#[embassy_executor::task]
async fn echo_task(mut port: Port) -> ! {
    loop {
        port.wait_connection().await;
        let _ = echo(&mut port).await;
    }
}

#[embassy_executor::task]
async fn time_task(mut port: Port) -> ! {
    loop {
        port.wait_connection().await;
        let _ = report_time(&mut port).await;
    }
}

#[embassy_executor::task]
async fn heartbeat_task() -> ! {
    loop {
        led_toggle();
        Timer::after_millis(1000).await;
    }
}

/// Sends back every packet, until the host closes the port.
async fn echo(port: &mut Port) -> Result<(), EndpointError> {
    let mut buf = [0; 64];
    let max = usize::from(port.max_packet_size());
    let mut n = port.read_packet(&mut buf).await?;
    loop {
        add(&ECHO_RECEIVED, n as u32);
        port.write_packet(&buf[..n]).await?;
        add(&ECHO_SENT, n as u32);

        n = if n < max {
            // A short packet ended the transfer, on both sides.
            port.read_packet(&mut buf).await?
        } else {
            // A full packet does not end a transfer: the host keeps it until
            // a shorter one comes, and Windows does not hand it to the
            // program before. If the next packet is already here, the
            // transfer goes on; if not, a zero-length packet ends it.
            match select(port.read_packet(&mut buf), yield_now()).await {
                Either::First(received) => received?,
                Either::Second(()) => {
                    port.write_packet(&[]).await?;
                    port.read_packet(&mut buf).await?
                }
            }
        };
        // Let the other tasks in, even while packets keep coming.
        yield_now().await;
    }
}

/// Once a second: `T <ticks>`, then the state of the USB hardware.
async fn report_time(port: &mut Port) -> Result<(), EndpointError> {
    let mut ticker = Ticker::every(Duration::from_secs(1));
    loop {
        ticker.next().await;
        let ticks = samd21_embassy_time::ticks();

        let mut line = Line::new();
        let _ = write!(line, "T {ticks}\r\n");
        port.write_packet(line.as_bytes()).await?;

        // SAFETY: reads only, of registers and of the descriptor table.
        let usb = unsafe { (*pac::Usb::ptr()).device() };

        // `D`: EPCFG, EPSTATUS and EPINTFLAG of endpoints 1 to 4, and
        // INTFLAG.
        let mut line = Line::new();
        let _ = write!(line, "D");
        for ep in 1..=4 {
            let _ = write!(
                line,
                " {:02x}{:02x}{:02x}",
                usb.epcfg(ep).read().bits(),
                usb.epstatus(ep).read().bits(),
                usb.epintflag(ep).read().bits(),
            );
        }
        let _ = write!(line, " {:04x}\r\n", usb.intflag().read().bits());
        port.write_packet(line.as_bytes()).await?;

        // `B`: ADDR and PCKSIZE of endpoint 1's OUT bank and endpoint 2's IN
        // bank, the echo port's two data banks.
        let table = usb.descadd().read().bits() as *const u32;
        let word = |ep: usize, bank: usize, n: usize| {
            // SAFETY: DESCADD points at the driver's table of 8 endpoints, 2
            // banks of 4 words each.
            unsafe { core::ptr::read_volatile(table.add(ep * 8 + bank * 4 + n)) }
        };
        let mut line = Line::new();
        let _ = write!(
            line,
            "B {:08x} {:08x} {:08x} {:08x}\r\n",
            word(1, 0, 0),
            word(1, 0, 1),
            word(2, 1, 0),
            word(2, 1, 1),
        );
        port.write_packet(line.as_bytes()).await?;

        // `C`: bytes the echo received and sent, and USB interrupts.
        let mut line = Line::new();
        let _ = write!(
            line,
            "C {} {} {}\r\n",
            ECHO_RECEIVED.load(Ordering::Relaxed),
            ECHO_SENT.load(Ordering::Relaxed),
            USB_INTERRUPTS.load(Ordering::Relaxed),
        );
        port.write_packet(line.as_bytes()).await?;
    }
}

/// One line for the time port: at most one 64-byte packet.
struct Line {
    buf: [u8; 64],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Line {
            buf: [0; 64],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len + bytes.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}
