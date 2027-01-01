//! An [`embassy-usb`] driver for the **SAMD21**'s USB device peripheral.
//!
//! With it, every `embassy-usb` class runs on a SAMD21 board, async: a serial
//! port (`CdcAcmClass`), a keyboard or gamepad (`HidWriter`), MIDI, or a class
//! of your own - on the Arduino MKR boards, the Nano 33 IoT and Zero, the
//! Feather M0, the XIAO...
//!
//! Tested on an Arduino MKR WiFi 1010 against Windows 11, with the
//! repository's hardware-in-the-loop bench: two serial ports at once, every
//! transfer size from 1 byte to 16 KiB, 221 KiB/s each way. Reports from
//! other boards and hosts are welcome.
//!
//! # Use
//!
//! ```ignore
//! use embassy_usb::class::cdc_acm::{CdcAcmClass, State};
//! use embassy_usb::{Builder, Config};
//!
//! samd21_embassy_usb::bind_usb_interrupt!();
//!
//! #[embassy_executor::main]
//! async fn main(_spawner: embassy_executor::Spawner) {
//!     let mut p = atsamd_hal::pac::Peripherals::take().unwrap();
//!     let mut clocks = atsamd_hal::clock::GenericClockController::with_external_32kosc(
//!         p.gclk, &mut p.pm, &mut p.sysctrl, &mut p.nvmctrl,
//!     );
//!     let pins = atsamd_hal::gpio::Pins::new(p.port);
//!     let driver = samd21_embassy_usb::Driver::new(p.usb, &mut clocks, &mut p.pm, pins.pa24, pins.pa25);
//!
//!     let mut config = Config::new(0xc0de, 0xcafe);
//!     config.product = Some("My SAMD21 device");
//!     // ... descriptor buffers, Builder::new, CdcAcmClass::new, builder.build(),
//!     // then run the device and the class together: see examples/usb_serial.rs.
//! }
//! ```
//!
//! # What it needs
//!
//! - **The crystal**: USB full speed wants 48 MHz within ±0.25 %, which holds
//!   when the DFLL is locked to the 32.768 kHz crystal
//!   (`GenericClockController::with_external_32kosc`), and not on the internal
//!   oscillator. A drifting clock enumerates intermittently, like a bad cable.
//! - **The `USB` interrupt**, declared in your binary by
//!   [`bind_usb_interrupt!`].
//! - **A critical section**, as for any Embassy application on a Cortex-M0+.
//!
//! # What it does, and does not do (yet)
//!
//! | | |
//! |---|---|
//! | Speed | full speed, 12 Mbit/s: the SAMD21's only speed |
//! | Endpoints | 0 (control) and 1 to 7, each usable IN and OUT: bulk, interrupt, isochronous |
//! | Packet memory | 1 KB for endpoints 1-7, plus 128 bytes for endpoint 0 |
//! | Transfers | split into packets in software, one packet buffered per direction |
//! | Suspend and resume | not reported: the SAMD21's flags cannot tell an unplugged bus from a suspended one, which would make suspend spurious. `remote_wakeup` is unsupported for that reason |
//!
//! # Full packets
//!
//! When a full packet (64 bytes) is the last one for now, follow it with a
//! zero-length one, `write_packet(&[])`: a full packet does not end a
//! transfer, and Windows does not hand its bytes to the program until
//! something does. The `usb_serial` example shows the pattern.
//!
//! [`embassy-usb`]: https://docs.rs/embassy-usb

#![cfg_attr(not(test), no_std)]

use core::marker::PhantomData;

use atsamd_hal::clock::GenericClockController;
use atsamd_hal::gpio::{AlternateG, AnyPin, PA24, PA25};
use atsamd_hal::pac;
use embassy_usb_driver::{
    Direction, EndpointAddress, EndpointAllocError, EndpointConfig, EndpointInfo, EndpointType,
    Speed,
};

mod bus;
mod endpoint;
mod hw;
mod packet;

pub use bus::Bus;
pub use endpoint::{Endpoint, In, Out};
pub use hw::on_interrupt;

// The driver, the bus and the endpoints move into whichever executor runs
// USB - an `InterruptExecutor`'s spawner requires `Send`. Checked here, so
// that no change takes it away unnoticed.
const _: fn() = || {
    fn send<T: Send>() {}
    send::<Driver<'static>>();
    send::<Bus<'static>>();
    send::<Endpoint<'static, In>>();
    send::<Endpoint<'static, Out>>();
};

use bus::BankConfig;
use hw::{ENDPOINTS, EP0_SIZE, MEMORY};

/// The USB device driver: hand it to `embassy_usb::Builder::new`.
pub struct Driver<'d> {
    outs: [Option<BankConfig>; ENDPOINTS],
    ins: [Option<BankConfig>; ENDPOINTS],
    next_free: usize,
    pins: (
        atsamd_hal::gpio::Pin<PA24, AlternateG>,
        atsamd_hal::gpio::Pin<PA25, AlternateG>,
    ),
    _phantom: PhantomData<&'d mut pac::Usb>,
}

impl Driver<'_> {
    /// Takes the USB peripheral and its two pins, and gives it its clock.
    ///
    /// # Panics
    ///
    /// If the USB generic clock was already configured: something else (a
    /// `usb-device` bus, say) is using the peripheral.
    pub fn new(
        _usb: pac::Usb,
        clocks: &mut GenericClockController,
        pm: &mut pac::Pm,
        dm: impl AnyPin<Id = PA24>,
        dp: impl AnyPin<Id = PA25>,
    ) -> Self {
        let gclk0 = clocks.gclk0();
        clocks
            .usb(&gclk0)
            .expect("samd21_embassy_usb::Driver::new: the USB clock was already configured");
        pm.apbbmask().modify(|_, w| w.usb_().set_bit());

        Driver {
            outs: [None; ENDPOINTS],
            ins: [None; ENDPOINTS],
            next_free: 0,
            pins: (dm.into().into_mode(), dp.into().into_mode()),
            _phantom: PhantomData,
        }
    }

    fn alloc(
        &mut self,
        dir: Direction,
        config: &EndpointConfig,
    ) -> Result<EndpointInfo, EndpointAllocError> {
        let ep_type = match config.ep_type {
            EndpointType::Isochronous => 2,
            EndpointType::Bulk => 3,
            EndpointType::Interrupt => 4,
            // Endpoint 0 is the only control endpoint, and it is the bus's.
            EndpointType::Control => return Err(EndpointAllocError),
        };
        let size_code = packet::size_code(config.max_packet_size).ok_or(EndpointAllocError)?;

        let banks = match dir {
            Direction::Out => &self.outs,
            Direction::In => &self.ins,
        };
        let ep = match config.addr {
            Some(addr) => {
                let ep = addr.index();
                if ep == 0 || ep >= ENDPOINTS || banks[ep].is_some() {
                    return Err(EndpointAllocError);
                }
                ep
            }
            None => (1..ENDPOINTS)
                .find(|&ep| banks[ep].is_none())
                .ok_or(EndpointAllocError)?,
        };

        let size = packet::align4(usize::from(config.max_packet_size));
        if self.next_free + size > MEMORY {
            return Err(EndpointAllocError);
        }
        // Within the pool, checked above; each allocation is handed out once.
        let offset = self.next_free;
        self.next_free += size;

        let bank = Some(BankConfig {
            ep_type,
            size_code,
            offset,
        });
        match dir {
            Direction::Out => self.outs[ep] = bank,
            Direction::In => self.ins[ep] = bank,
        }

        let mut info = EndpointInfo::new(
            EndpointAddress::from_parts(ep, dir),
            config.ep_type,
            config.max_packet_size,
            config.interval,
        );
        info.full_speed_max_packet_size = config.max_packet_size;
        Ok(info)
    }
}

impl<'d> embassy_usb_driver::Driver<'d> for Driver<'d> {
    type EndpointOut = Endpoint<'d, Out>;
    type EndpointIn = Endpoint<'d, In>;
    type Bus = Bus<'d>;

    fn max_speed(&self) -> Speed {
        Speed::Full
    }

    fn alloc_endpoint_out(
        &mut self,
        config: &EndpointConfig,
    ) -> Result<Self::EndpointOut, EndpointAllocError> {
        Ok(Endpoint {
            info: self.alloc(Direction::Out, config)?,
            _phantom: PhantomData,
        })
    }

    fn alloc_endpoint_in(
        &mut self,
        config: &EndpointConfig,
    ) -> Result<Self::EndpointIn, EndpointAllocError> {
        Ok(Endpoint {
            info: self.alloc(Direction::In, config)?,
            _phantom: PhantomData,
        })
    }

    fn start(self, control_max_packet_size: u16) -> Bus<'d> {
        Bus {
            outs: self.outs,
            ins: self.ins,
            // 8, 16, 32 or 64 at full speed; endpoint 0's banks hold 64.
            control_max: usize::from(control_max_packet_size).clamp(8, EP0_SIZE),
            power_reported: false,
            _pins: self.pins,
            _phantom: PhantomData,
        }
    }
}

/// Declares the `USB` interrupt handler in your binary, and points it at
/// [`on_interrupt`].
///
/// ```ignore
/// samd21_embassy_usb::bind_usb_interrupt!();
/// ```
///
/// A handler defined inside a library compiles, and is then left out of the
/// binary some of the time: the vector table's weak default already satisfies
/// the linker. A handler compiled in the binary cannot be left out.
#[macro_export]
macro_rules! bind_usb_interrupt {
    () => {
        #[allow(non_snake_case)]
        #[unsafe(no_mangle)]
        unsafe extern "C" fn USB() {
            $crate::on_interrupt();
        }
    };
}
