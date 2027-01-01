//! A USB serial port that echoes back whatever it receives, with
//! `embassy-usb` on `samd21-embassy-usb`.
//!
//! Open the port in any terminal, type, and the characters come back. The
//! device enumerates with a test VID/PID (0xC0DE:0xCAFE), which is fine on a
//! bench and must not ship: use a pair you own, or your board maker's.
//!
//! Flash it by double-tapping reset first: this program does not implement
//! Arduino's 1200-baud reset.

#![no_std]
#![no_main]

use panic_halt as _;
// Linked for its `critical-section` feature: the executor needs
// compare-and-swap, which the Cortex-M0+ does not have.
use portable_atomic as _;

use atsamd_hal::clock::GenericClockController;
use atsamd_hal::gpio::Pins;
use atsamd_hal::pac::Peripherals;
use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_futures::select::{Either, select};
use embassy_futures::yield_now;
use embassy_usb::class::cdc_acm::device::{self as cdc_acm, CdcAcmClass};
use embassy_usb::driver::EndpointError;
use embassy_usb::{Builder, Config};
use samd21_embassy_usb::Driver;

samd21_embassy_usb::bind_usb_interrupt!();

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut p = Peripherals::take().unwrap();
    // The crystal: USB needs 48 MHz within 0.25 %.
    let mut clocks = GenericClockController::with_external_32kosc(
        p.gclk,
        &mut p.pm,
        &mut p.sysctrl,
        &mut p.nvmctrl,
    );
    let pins = Pins::new(p.port);
    let driver = Driver::new(p.usb, &mut clocks, &mut p.pm, pins.pa24, pins.pa25);

    let mut config = Config::new(0xc0de, 0xcafe);
    config.manufacturer = Some("samd21-embassy-usb");
    config.product = Some("USB serial example");
    config.serial_number = Some("usb_serial");
    config.max_packet_size_0 = 64;

    // Buffers for the descriptors and control transfers. `main` never
    // returns, so they live as long as the device.
    let mut config_descriptor = [0; 256];
    let mut bos_descriptor = [0; 256];
    let mut msos_descriptor = [0; 256];
    let mut control_buf = [0; 64];
    let mut state = cdc_acm::State::new();

    let mut builder = Builder::new(
        driver,
        config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );
    let mut class = CdcAcmClass::new(&mut builder, &mut state, cdc_acm::Config::new());
    let mut usb = builder.build();

    // The device (enumeration, control requests) and the echo run together.
    let echo = async {
        loop {
            class.wait_connection().await;
            let _ = echo(&mut class).await;
        }
    };
    join(usb.run(), echo).await;
}

/// Sends back every packet, until the host closes the port.
async fn echo<'d>(class: &mut CdcAcmClass<'d, Driver<'d>>) -> Result<(), EndpointError> {
    let mut buf = [0; 64];
    let max = usize::from(class.max_packet_size());
    let mut n = class.read_packet(&mut buf).await?;
    loop {
        class.write_packet(&buf[..n]).await?;
        n = if n < max {
            // A short packet ended the transfer, on both sides.
            class.read_packet(&mut buf).await?
        } else {
            // A full packet does not end a transfer: the host keeps it until
            // a shorter one comes, and Windows does not hand it to the
            // program before. If the next packet is already here, the
            // transfer goes on; if not, a zero-length packet ends it.
            match select(class.read_packet(&mut buf), yield_now()).await {
                Either::First(received) => received?,
                Either::Second(()) => {
                    class.write_packet(&[]).await?;
                    class.read_packet(&mut buf).await?
                }
            }
        };
    }
}
