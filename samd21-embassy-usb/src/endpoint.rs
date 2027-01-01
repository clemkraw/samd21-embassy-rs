//! Endpoints 1 to 7: bulk, interrupt and isochronous, IN and OUT.

use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use embassy_usb_driver::{EndpointError, EndpointInfo, EndpointType};

use crate::hw::{self, Dir, STATE, regs};
use crate::packet::{self, Packets};

/// Direction marker: host to device.
pub enum Out {}
/// Direction marker: device to host.
pub enum In {}

/// One endpoint, handed out by [`Driver`](crate::Driver) and used through
/// the `embassy-usb-driver` traits. You do not make these yourself: the
/// `embassy-usb` classes allocate them.
pub struct Endpoint<'d, D> {
    pub(crate) info: EndpointInfo,
    pub(crate) _phantom: PhantomData<(&'d mut (), D)>,
}

trait Direction {
    const DIR: Dir;
}
impl Direction for Out {
    const DIR: Dir = Dir::Out;
}
impl Direction for In {
    const DIR: Dir = Dir::In;
}

pub(crate) fn set_stall(ep: usize, dir: Dir, stalled: bool) {
    let r = regs();
    match (dir, stalled) {
        (Dir::Out, true) => r.epstatusset(ep).write(|w| w.stallrq0().set_bit()),
        (Dir::In, true) => r.epstatusset(ep).write(|w| w.stallrq1().set_bit()),
        // Clearing a halt also resets the data toggle to DATA0 (USB 2.0,
        // 9.4.5), which the host assumes after CLEAR_FEATURE(ENDPOINT_HALT).
        (Dir::Out, false) => r.epstatusclr(ep).write(|w| {
            w.stallrq0().set_bit();
            w.dtglout().set_bit()
        }),
        (Dir::In, false) => r.epstatusclr(ep).write(|w| {
            w.stallrq1().set_bit();
            w.dtglin().set_bit()
        }),
    }
}

pub(crate) fn is_stalled(ep: usize, dir: Dir) -> bool {
    let s = regs().epstatus(ep).read();
    match dir {
        Dir::Out => s.stallrq0().bit_is_set(),
        Dir::In => s.stallrq1().bit_is_set(),
    }
}

#[allow(private_bounds)]
impl<D: Direction> embassy_usb_driver::Endpoint for Endpoint<'_, D> {
    fn info(&self) -> EndpointInfo {
        self.info
    }

    async fn wait_enabled(&mut self) {
        let ep = self.info.addr.index();
        poll_fn(|cx| {
            STATE.waker(ep, D::DIR).register(cx.waker());
            if STATE.is_enabled(ep, D::DIR) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    fn is_enabled(&self) -> bool {
        STATE.is_enabled(self.info.addr.index(), D::DIR)
    }

    async fn set_stalled(&mut self, stalled: bool) {
        set_stall(self.info.addr.index(), D::DIR, stalled);
    }

    fn is_stalled(&self) -> bool {
        is_stalled(self.info.addr.index(), D::DIR)
    }
}

impl embassy_usb_driver::EndpointOut for Endpoint<'_, Out> {
    async fn read_transfer(&mut self, buf: &mut [u8]) -> Result<usize, EndpointError> {
        let ep = self.info.addr.index();
        let max = usize::from(self.info.max_packet_size);
        let iso = self.info.ep_type == EndpointType::Isochronous;
        let r = regs();
        let mut total = 0;

        loop {
            // Wait for the bank to hold a packet: BK0RDY is set by the
            // hardware on reception, and cleared by us once it is read.
            let received = poll_fn(|cx| {
                STATE.ep_out[ep].register(cx.waker());
                r.epintenset(ep).write(|w| w.trcpt0().set_bit());
                if !STATE.is_enabled(ep, Dir::Out) {
                    return Poll::Ready(Err(EndpointError::Disabled));
                }
                if r.epstatus(ep).read().bk0rdy().bit_is_set() {
                    Poll::Ready(Ok(hw::byte_count(ep, Dir::Out)))
                } else {
                    Poll::Pending
                }
            })
            .await?;

            let room = buf.len() - total;
            let overflow = received > room;
            if !overflow {
                hw::copy_from(hw::buffer(ep, Dir::Out), &mut buf[total..total + received]);
                total += received;
            }

            // Hand the bank back: the next packet may come in.
            r.epintflag(ep).write(|w| {
                w.trcpt0().set_bit();
                w.trfail0().set_bit()
            });
            r.epstatusclr(ep).write(|w| w.bk0rdy().set_bit());

            if overflow {
                return Err(EndpointError::BufferOverflow);
            }
            // One packet per service interval on an isochronous endpoint.
            if iso || packet::out_transfer_done(received, max, total, buf.len()) {
                return Ok(total);
            }
        }
    }
}

impl embassy_usb_driver::EndpointIn for Endpoint<'_, In> {
    async fn write_transfer(&mut self, buf: &[u8], needs_zlp: bool) -> Result<(), EndpointError> {
        let ep = self.info.addr.index();
        let max = usize::from(self.info.max_packet_size);
        if self.info.ep_type == EndpointType::Isochronous {
            if buf.len() > max {
                return Err(EndpointError::BufferOverflow);
            }
            return send(ep, buf).await;
        }
        for (offset, len) in Packets::new(buf.len(), max, needs_zlp) {
            send(ep, &buf[offset..offset + len]).await?;
        }
        Ok(())
    }
}

/// Queues one packet on an IN endpoint, once the previous one has left.
/// Returns as soon as it is queued: the hardware sends it when the host asks.
async fn send(ep: usize, data: &[u8]) -> Result<(), EndpointError> {
    wait_in_free(ep).await?;
    let r = regs();
    hw::copy_to(data, hw::buffer(ep, Dir::In));
    hw::set_byte_count(ep, Dir::In, data.len());
    r.epintflag(ep).write(|w| {
        w.trcpt1().set_bit();
        w.trfail1().set_bit()
    });
    r.epstatusset(ep).write(|w| w.bk1rdy().set_bit());
    Ok(())
}

/// Waits for an IN bank to be free: BK1RDY is ours to set, and the
/// hardware's to clear once the host has collected the packet.
pub(crate) async fn wait_in_free(ep: usize) -> Result<(), EndpointError> {
    let r = regs();
    poll_fn(|cx| {
        STATE.ep_in[ep].register(cx.waker());
        r.epintenset(ep).write(|w| w.trcpt1().set_bit());
        if !STATE.is_enabled(ep, Dir::In) {
            return Poll::Ready(Err(EndpointError::Disabled));
        }
        if r.epstatus(ep).read().bk1rdy().bit_is_clear() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    })
    .await
}
