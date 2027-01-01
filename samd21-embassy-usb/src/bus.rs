//! The bus: enabling the peripheral, bus events, the control pipe on
//! endpoint 0, and enabling the other endpoints.

use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use atsamd_hal::calibration::{usb_transn_cal, usb_transp_cal, usb_trim_cal};
use atsamd_hal::gpio::{AlternateG, PA24, PA25, Pin};
use atsamd_hal::pac;
use embassy_usb_driver::{
    EndpointAddress, EndpointDisabledError, EndpointError, Event, Speed, Unsupported,
};

use crate::endpoint::{is_stalled, set_stall};
use crate::hw::{self, Dir, ENDPOINTS, EP0_IN, EP0_OUT, STATE, TABLE, regs};
use crate::packet::{self, Packets};

/// How one endpoint bank is to be configured when it is enabled.
#[derive(Clone, Copy)]
pub(crate) struct BankConfig {
    /// The `EPCFG.EPTYPE` value: 2 isochronous, 3 bulk, 4 interrupt.
    pub(crate) ep_type: u8,
    pub(crate) size_code: u32,
    /// Where the bank's buffer starts in the packet memory. An offset rather
    /// than a pointer, so that the driver stays `Send`.
    pub(crate) offset: usize,
}

/// `EPCFG.EPTYPE` for a control endpoint.
const CONTROL: u8 = 1;

/// The USB bus, with the control pipe. Made by
/// [`Driver::start`](embassy_usb_driver::Driver::start), used by
/// `embassy-usb`'s `UsbDevice`.
pub struct Bus<'d> {
    pub(crate) outs: [Option<BankConfig>; ENDPOINTS],
    pub(crate) ins: [Option<BankConfig>; ENDPOINTS],
    pub(crate) control_max: usize,
    pub(crate) power_reported: bool,
    pub(crate) _pins: (Pin<PA24, AlternateG>, Pin<PA25, AlternateG>),
    pub(crate) _phantom: PhantomData<&'d mut pac::Usb>,
}

/// Whether the control request in progress is over: the bus was reset, or
/// the host sent a new SETUP. Reads the flags without clearing them, so that
/// `poll` still reports the event.
fn control_aborted() -> bool {
    let r = regs();
    r.intflag().read().eorst().bit_is_set() || r.epintflag(0).read().rxstp().bit_is_set()
}

/// Endpoint 0's banks: control, both directions, empty.
fn configure_ep0(control_max: usize) {
    let r = regs();
    let size_code = packet::size_code(control_max as u16).unwrap_or(3);
    hw::configure_bank(0, Dir::Out, EP0_OUT.get().cast(), size_code);
    hw::configure_bank(0, Dir::In, EP0_IN.get().cast(), size_code);
    // SAFETY: 1 is EPTYPE's "control" value.
    r.epcfg(0).write(|w| unsafe {
        w.eptype0().bits(CONTROL);
        w.eptype1().bits(CONTROL)
    });
    r.epstatusclr(0).write(|w| {
        w.bk0rdy().set_bit();
        w.bk1rdy().set_bit();
        w.stallrq0().set_bit();
        w.stallrq1().set_bit()
    });
    // SAFETY: write-one-to-clear; every flag.
    r.epintflag(0).write(|w| unsafe { w.bits(0xFF) });
}

/// Waits for endpoint 0's IN bank to be free, or the request to be over.
async fn ep0_wait_in_free() -> Result<(), EndpointDisabledError> {
    let r = regs();
    poll_fn(|cx| {
        STATE.ep_in[0].register(cx.waker());
        r.epintenset(0).write(|w| {
            w.trcpt1().set_bit();
            w.rxstp().set_bit()
        });
        r.intenset().write(|w| w.eorst().set_bit());
        if control_aborted() {
            Poll::Ready(Err(EndpointDisabledError))
        } else if r.epstatus(0).read().bk1rdy().bit_is_clear() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    })
    .await
}

/// Queues one packet on endpoint 0 IN.
async fn ep0_send(data: &[u8]) -> Result<(), EndpointDisabledError> {
    ep0_wait_in_free().await?;
    let r = regs();
    hw::copy_to(data, EP0_IN.get().cast());
    hw::set_byte_count(0, Dir::In, data.len());
    r.epintflag(0).write(|w| {
        w.trcpt1().set_bit();
        w.trfail1().set_bit()
    });
    r.epstatusset(0).write(|w| w.bk1rdy().set_bit());
    Ok(())
}

impl embassy_usb_driver::Bus for Bus<'_> {
    async fn enable(&mut self) {
        let r = regs();

        r.ctrla().modify(|_, w| w.swrst().set_bit());
        while r.syncbusy().read().swrst().bit_is_set() {}

        // SAFETY: the table is static, so it outlives the peripheral's use.
        r.descadd()
            .write(|w| unsafe { w.descadd().bits(TABLE.get() as u32) });
        // The pads' factory calibration, from the NVM software calibration
        // row: without it, the signal levels are off and some hosts fail.
        // SAFETY: the values are 5, 5 and 3 bits, the fields' widths.
        r.padcal().modify(|_, w| unsafe {
            w.transn().bits(usb_transn_cal());
            w.transp().bits(usb_transp_cal());
            w.trim().bits(usb_trim_cal())
        });
        // Highest quality of service for the DMA's RAM accesses: a late
        // packet is a failed transaction.
        // SAFETY: 0b11 is the "high" QoS level.
        r.qosctrl().modify(|_, w| unsafe {
            w.dqos().bits(0b11);
            w.cqos().bits(0b11)
        });
        r.ctrla().modify(|_, w| {
            w.mode().device();
            w.runstdby().set_bit()
        });
        r.ctrlb().modify(|_, w| w.spdconf().fs());
        r.ctrla().modify(|_, w| w.enable().set_bit());
        while r.syncbusy().read().enable().bit_is_set() {}

        // SAFETY: write-one-to-clear; every pending flag.
        r.intflag()
            .write(|w| unsafe { w.bits(r.intflag().read().bits()) });

        // Endpoint 0 before attaching: a host may send its first SETUP
        // before it resets the bus.
        configure_ep0(self.control_max);
        STATE.reset_enabled();
        r.intenset().write(|w| w.eorst().set_bit());
        r.epintenset(0).write(|w| w.rxstp().set_bit());

        // SAFETY: the handler only touches registers and the shared state,
        // all initialised above.
        unsafe { pac::NVIC::unmask(pac::Interrupt::USB) };

        // Attach: the pull-up on D+ tells the host a full-speed device is
        // there.
        r.ctrlb().modify(|_, w| w.detach().clear_bit());
    }

    async fn disable(&mut self) {
        let r = regs();
        r.ctrlb().modify(|_, w| w.detach().set_bit());
        pac::NVIC::mask(pac::Interrupt::USB);
        r.ctrla().modify(|_, w| w.enable().clear_bit());
        while r.syncbusy().read().enable().bit_is_set() {}
        STATE.reset_enabled();
    }

    async fn poll(&mut self) -> Event {
        // No VBUS detection on the SAMD21: the board is powered by the bus
        // it is plugged into, so power is there from the start. Reporting it
        // is what makes embassy-usb call `enable`.
        if !self.power_reported {
            self.power_reported = true;
            return Event::PowerDetected;
        }

        let r = regs();
        let control_max = self.control_max;
        poll_fn(|cx| {
            STATE.bus.register(cx.waker());
            r.intenset().write(|w| w.eorst().set_bit());
            r.epintenset(0).write(|w| w.rxstp().set_bit());

            // A bus event before a SETUP: a reset makes a SETUP received
            // before it stale.
            if r.intflag().read().eorst().bit_is_set() {
                r.intflag().write(|w| w.eorst().set_bit());
                // After a reset the device has no address, endpoint 0 starts
                // again, and every other endpoint is disabled until the host
                // configures the device anew.
                // SAFETY: 0 is address 0 with ADDEN clear, DADD's reset value.
                r.dadd().write(|w| unsafe { w.bits(0) });
                configure_ep0(control_max);
                for ep in 1..ENDPOINTS {
                    // SAFETY: 0 disables both banks.
                    r.epcfg(ep).write(|w| unsafe { w.bits(0) });
                    // SAFETY: EPINTENCLR: every interrupt of the endpoint.
                    r.epintenclr(ep).write(|w| unsafe { w.bits(0xFF) });
                }
                STATE.reset_enabled();
                return Poll::Ready(Event::Reset(Speed::Full));
            }

            if r.epintflag(0).read().rxstp().bit_is_set() {
                // The hardware wrote the SETUP's 8 bytes into bank 0. Copy
                // them *before* clearing RXSTP: clearing it lets the hardware
                // overwrite the bank (datasheet, "Management of SETUP
                // Transactions").
                let mut setup = [0u8; 8];
                hw::copy_from(EP0_OUT.get().cast(), &mut setup);
                r.epintflag(0).write(|w| {
                    w.rxstp().set_bit();
                    w.trcpt0().set_bit();
                    w.trcpt1().set_bit();
                    w.trfail0().set_bit();
                    w.trfail1().set_bit()
                });
                // Both banks free for the new request, and no stall left from
                // the last one: an IN packet of an abandoned request must not
                // go out as the answer to this one.
                r.epstatusclr(0).write(|w| {
                    w.bk0rdy().set_bit();
                    w.bk1rdy().set_bit();
                    w.stallrq0().set_bit();
                    w.stallrq1().set_bit()
                });
                return Poll::Ready(Event::Setup(setup));
            }

            Poll::Pending
        })
        .await
    }

    fn control_max_packet_size(&self) -> usize {
        self.control_max
    }

    async fn control_data_out(&mut self, buf: &mut [u8]) -> Result<usize, EndpointError> {
        let r = regs();
        let max = self.control_max;
        let mut total = 0;
        loop {
            let received = poll_fn(|cx| {
                STATE.ep_out[0].register(cx.waker());
                r.epintenset(0).write(|w| {
                    w.trcpt0().set_bit();
                    w.rxstp().set_bit()
                });
                r.intenset().write(|w| w.eorst().set_bit());
                if control_aborted() {
                    return Poll::Ready(Err(EndpointError::Disabled));
                }
                if r.epstatus(0).read().bk0rdy().bit_is_set() {
                    Poll::Ready(Ok(hw::byte_count(0, Dir::Out)))
                } else {
                    Poll::Pending
                }
            })
            .await?;

            let room = buf.len() - total;
            let overflow = received > room;
            if !overflow {
                hw::copy_from(EP0_OUT.get().cast(), &mut buf[total..total + received]);
                total += received;
            }
            r.epintflag(0).write(|w| w.trcpt0().set_bit());
            r.epstatusclr(0).write(|w| w.bk0rdy().set_bit());

            if overflow {
                return Err(EndpointError::BufferOverflow);
            }
            if packet::out_transfer_done(received, max, total, buf.len()) {
                return Ok(total);
            }
        }
    }

    async fn control_data_in(
        &mut self,
        data: &[u8],
        needs_zlp: bool,
    ) -> Result<(), EndpointDisabledError> {
        // The status stage that follows is an OUT zero-length packet from the
        // host: bank 0 must be free for the hardware to acknowledge it.
        regs().epstatusclr(0).write(|w| w.bk0rdy().set_bit());

        for (offset, len) in Packets::new(data.len(), self.control_max, needs_zlp) {
            ep0_send(&data[offset..offset + len]).await?;
        }
        ep0_wait_in_free().await?;

        // The status stage: the host's zero-length OUT packet. Consume it, so
        // that bank 0 is empty when the next SETUP arrives, rather than
        // relying on the hardware to accept a SETUP into a full bank.
        let r = regs();
        poll_fn(|cx| {
            STATE.ep_out[0].register(cx.waker());
            r.epintenset(0).write(|w| {
                w.trcpt0().set_bit();
                w.rxstp().set_bit()
            });
            r.intenset().write(|w| w.eorst().set_bit());
            if control_aborted() {
                Poll::Ready(Err(EndpointDisabledError))
            } else if r.epstatus(0).read().bk0rdy().bit_is_set() {
                r.epintflag(0).write(|w| w.trcpt0().set_bit());
                r.epstatusclr(0).write(|w| w.bk0rdy().set_bit());
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        })
        .await
    }

    async fn control_accept(&mut self) {
        // The status stage of a request with no data, or with OUT data: an IN
        // zero-length packet, and the host collecting it.
        if ep0_send(&[]).await.is_ok() {
            let _ = ep0_wait_in_free().await;
        }
    }

    async fn control_reject(&mut self) {
        // The hardware clears both stalls itself on the next SETUP.
        regs().epstatusset(0).write(|w| {
            w.stallrq0().set_bit();
            w.stallrq1().set_bit()
        });
    }

    async fn control_accept_set_address(&mut self, addr: u8) {
        // Status stage first, at the old address (0): the new one applies
        // only once the host has the acknowledgement (USB 2.0, 9.4.6).
        if ep0_send(&[]).await.is_err() || ep0_wait_in_free().await.is_err() {
            return;
        }
        // SAFETY: a 7-bit address in the 7-bit field.
        regs()
            .dadd()
            .write(|w| unsafe { w.dadd().bits(addr & 0x7F).adden().set_bit() });
    }

    async fn endpoint_set_enabled(&mut self, ep_addr: EndpointAddress, enabled: bool) {
        let ep = ep_addr.index();
        if ep == 0 || ep >= ENDPOINTS {
            return;
        }
        let dir = if ep_addr.is_in() { Dir::In } else { Dir::Out };
        let config = match dir {
            Dir::Out => self.outs[ep],
            Dir::In => self.ins[ep],
        };
        let Some(config) = config else { return };
        let r = regs();

        if enabled {
            hw::configure_bank(ep, dir, hw::pool_at(config.offset), config.size_code);
            // SAFETY: EPTYPE values come from the allocation: 2, 3 or 4.
            match dir {
                Dir::Out => {
                    r.epcfg(ep)
                        .modify(|_, w| unsafe { w.eptype0().bits(config.ep_type) });
                    // Bank empty, ready to receive; no stall; DATA0.
                    r.epstatusclr(ep).write(|w| {
                        w.bk0rdy().set_bit();
                        w.stallrq0().set_bit();
                        w.dtglout().set_bit()
                    });
                    r.epintflag(ep).write(|w| {
                        w.trcpt0().set_bit();
                        w.trfail0().set_bit()
                    });
                }
                Dir::In => {
                    // SAFETY: as for the OUT bank.
                    r.epcfg(ep)
                        .modify(|_, w| unsafe { w.eptype1().bits(config.ep_type) });
                    // Nothing queued; no stall; DATA0.
                    r.epstatusclr(ep).write(|w| {
                        w.bk1rdy().set_bit();
                        w.stallrq1().set_bit();
                        w.dtglin().set_bit()
                    });
                    r.epintflag(ep).write(|w| {
                        w.trcpt1().set_bit();
                        w.trfail1().set_bit()
                    });
                }
            }
        } else {
            // SAFETY: 0 disables the bank.
            match dir {
                Dir::Out => r.epcfg(ep).modify(|_, w| unsafe { w.eptype0().bits(0) }),
                Dir::In => r.epcfg(ep).modify(|_, w| unsafe { w.eptype1().bits(0) }),
            }
        }
        // Wakes anything waiting on the endpoint, either way.
        STATE.set_enabled(ep, dir, enabled);
    }

    fn endpoint_is_enabled(&mut self, ep_addr: EndpointAddress) -> bool {
        let dir = if ep_addr.is_in() { Dir::In } else { Dir::Out };
        ep_addr.index() < ENDPOINTS && STATE.is_enabled(ep_addr.index(), dir)
    }

    async fn endpoint_set_stalled(&mut self, ep_addr: EndpointAddress, stalled: bool) {
        if ep_addr.index() >= ENDPOINTS {
            return;
        }
        let dir = if ep_addr.is_in() { Dir::In } else { Dir::Out };
        set_stall(ep_addr.index(), dir, stalled);
        if !stalled && dir == Dir::Out {
            // "Prepared to receive data again".
            regs()
                .epstatusclr(ep_addr.index())
                .write(|w| w.bk0rdy().set_bit());
        }
    }

    fn endpoint_is_stalled(&mut self, ep_addr: EndpointAddress) -> bool {
        let dir = if ep_addr.is_in() { Dir::In } else { Dir::Out };
        ep_addr.index() < ENDPOINTS && is_stalled(ep_addr.index(), dir)
    }

    async fn remote_wakeup(&mut self) -> Result<(), Unsupported> {
        // Suspend is not reported yet (see the crate documentation), so the
        // device never knows it may wake the host.
        Err(Unsupported)
    }
}
