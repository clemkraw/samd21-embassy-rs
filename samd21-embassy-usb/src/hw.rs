//! What the hardware and the futures share: the registers, the endpoint
//! descriptor table the USB DMA reads, the packet memory, the wakers, and
//! which endpoints are enabled.

use core::cell::{Cell, UnsafeCell};
use core::ptr;

use atsamd_hal::pac;
use critical_section::Mutex;
use embassy_sync::waitqueue::AtomicWaker;

use crate::packet;

/// Endpoints 0 to 7: the SAMD21 has eight, each with an OUT bank (0) and an
/// IN bank (1).
pub(crate) const ENDPOINTS: usize = 8;

/// Bytes of packet memory for every endpoint bank but endpoint 0's. Enough
/// for a serial port (64 + 64 + 8) and a HID interface (64 + 64) with room to
/// spare; an allocation that does not fit fails with `EndpointAllocError`.
pub(crate) const MEMORY: usize = 1024;

/// Endpoint 0's banks, reserved apart: 64 bytes each, the largest control
/// packet at full speed.
pub(crate) const EP0_SIZE: usize = 64;

pub(crate) fn regs() -> &'static pac::usb::Device {
    // SAFETY: the driver owns the peripheral (`Driver::new` took `pac::Usb`),
    // and every register it touches is either written only by the owner or
    // is a write-one-to-clear/set register, which needs no read-modify-write.
    unsafe { (*pac::Usb::ptr()).device() }
}

/// A `static` the hardware reads and writes behind the compiler's back.
pub(crate) struct Shared<T>(UnsafeCell<T>);

// SAFETY: accessed with volatile operations, by one driver, on one core.
unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    const fn new(value: T) -> Self {
        Shared(UnsafeCell::new(value))
    }

    pub(crate) fn get(&self) -> *mut T {
        self.0.get()
    }
}

/// One bank of the endpoint descriptor table, as the datasheet lays it out
/// ("Endpoint Descriptor Structure"): 16 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Bank {
    addr: u32,
    pcksize: u32,
    extreg: u16,
    status_bk: u8,
    _reserved: [u8; 5],
}

/// The descriptor table: two banks for each of the eight endpoints. `DESCADD`
/// points at it.
#[repr(C, align(4))]
pub(crate) struct Table([[Bank; 2]; ENDPOINTS]);

const EMPTY_BANK: Bank = Bank {
    addr: 0,
    pcksize: 0,
    extreg: 0,
    status_bk: 0,
    _reserved: [0; 5],
};

pub(crate) static TABLE: Shared<Table> = Shared::new(Table([[EMPTY_BANK, EMPTY_BANK]; ENDPOINTS]));

/// Word-aligned packet memory.
#[repr(C, align(4))]
pub(crate) struct Memory<const N: usize>([u8; N]);

pub(crate) static POOL: Shared<Memory<MEMORY>> = Shared::new(Memory([0; MEMORY]));

/// The address `offset` bytes into the packet memory.
pub(crate) fn pool_at(offset: usize) -> *mut u8 {
    debug_assert!(offset < MEMORY);
    // SAFETY: `Driver::alloc` hands out offsets inside the pool only.
    unsafe { POOL.get().cast::<u8>().add(offset) }
}
pub(crate) static EP0_OUT: Shared<Memory<EP0_SIZE>> = Shared::new(Memory([0; EP0_SIZE]));
pub(crate) static EP0_IN: Shared<Memory<EP0_SIZE>> = Shared::new(Memory([0; EP0_SIZE]));

/// Bank 0 receives (OUT), bank 1 sends (IN).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dir {
    Out = 0,
    In = 1,
}

fn bank(ep: usize, dir: Dir) -> *mut Bank {
    // SAFETY: in bounds for ep < 8; a raw pointer, not a reference, because
    // the DMA writes these too.
    unsafe { ptr::addr_of_mut!((*TABLE.get()).0[ep][dir as usize]) }
}

/// Points a bank at its buffer and sets its packet size, empty.
pub(crate) fn configure_bank(ep: usize, dir: Dir, buffer: *mut u8, size_code: u32) {
    let b = bank(ep, dir);
    // SAFETY: `b` is a valid bank; volatile, because the DMA reads it.
    unsafe {
        ptr::write_volatile(ptr::addr_of_mut!((*b).addr), buffer as u32);
        ptr::write_volatile(
            ptr::addr_of_mut!((*b).pcksize),
            packet::pcksize(size_code, 0),
        );
    }
}

/// Sets how many bytes an IN bank is to send.
pub(crate) fn set_byte_count(ep: usize, dir: Dir, count: usize) {
    let b = bank(ep, dir);
    // SAFETY: as above.
    unsafe {
        let p = ptr::addr_of_mut!((*b).pcksize);
        let size_code = ptr::read_volatile(p) >> 28;
        ptr::write_volatile(p, packet::pcksize(size_code, count));
    }
}

/// How many bytes an OUT bank received.
pub(crate) fn byte_count(ep: usize, dir: Dir) -> usize {
    let b = bank(ep, dir);
    // SAFETY: as above.
    packet::byte_count(unsafe { ptr::read_volatile(ptr::addr_of!((*b).pcksize)) })
}

/// The address the bank's buffer is at.
pub(crate) fn buffer(ep: usize, dir: Dir) -> *mut u8 {
    let b = bank(ep, dir);
    // SAFETY: as above.
    unsafe { ptr::read_volatile(ptr::addr_of!((*b).addr)) as *mut u8 }
}

/// Copies out of packet memory, byte by byte: the DMA may have written it,
/// so the compiler must not assume anything about its contents.
pub(crate) fn copy_from(src: *const u8, dst: &mut [u8]) {
    for (i, byte) in dst.iter_mut().enumerate() {
        // SAFETY: `src` points at a buffer at least `dst.len()` long: the
        // byte count the hardware reports never exceeds the bank's size.
        *byte = unsafe { ptr::read_volatile(src.add(i)) };
    }
}

/// Copies into packet memory, byte by byte.
pub(crate) fn copy_to(src: &[u8], dst: *mut u8) {
    for (i, &byte) in src.iter().enumerate() {
        // SAFETY: callers never copy more than the bank's size.
        unsafe { ptr::write_volatile(dst.add(i), byte) };
    }
}

/// The wakers, and which endpoints are enabled.
pub(crate) struct State {
    pub(crate) bus: AtomicWaker,
    pub(crate) ep_out: [AtomicWaker; ENDPOINTS],
    pub(crate) ep_in: [AtomicWaker; ENDPOINTS],
    /// Bit `n`: OUT endpoint `n` is enabled. Bit `8 + n`: IN endpoint `n`.
    enabled: Mutex<Cell<u16>>,
}

pub(crate) static STATE: State = State {
    bus: AtomicWaker::new(),
    ep_out: [const { AtomicWaker::new() }; ENDPOINTS],
    ep_in: [const { AtomicWaker::new() }; ENDPOINTS],
    enabled: Mutex::new(Cell::new(0)),
};

fn bit(ep: usize, dir: Dir) -> u16 {
    1 << (ep + 8 * dir as usize)
}

impl State {
    pub(crate) fn is_enabled(&self, ep: usize, dir: Dir) -> bool {
        critical_section::with(|cs| self.enabled.borrow(cs).get() & bit(ep, dir) != 0)
    }

    pub(crate) fn set_enabled(&self, ep: usize, dir: Dir, enabled: bool) {
        critical_section::with(|cs| {
            let cell = self.enabled.borrow(cs);
            let mask = bit(ep, dir);
            cell.set(if enabled {
                cell.get() | mask
            } else {
                cell.get() & !mask
            });
        });
        self.waker(ep, dir).wake();
    }

    /// Only endpoint 0 enabled: the state after a bus reset.
    pub(crate) fn reset_enabled(&self) {
        critical_section::with(|cs| {
            self.enabled
                .borrow(cs)
                .set(bit(0, Dir::Out) | bit(0, Dir::In))
        });
        self.wake_all();
    }

    pub(crate) fn waker(&self, ep: usize, dir: Dir) -> &AtomicWaker {
        match dir {
            Dir::Out => &self.ep_out[ep],
            Dir::In => &self.ep_in[ep],
        }
    }

    pub(crate) fn wake_all(&self) {
        self.bus.wake();
        for w in self.ep_out.iter().chain(self.ep_in.iter()) {
            w.wake();
        }
    }
}

/// Drives the driver. Must be called from the `USB` interrupt handler, and
/// from nowhere else; [`bind_usb_interrupt!`](crate::bind_usb_interrupt)
/// declares that handler for you.
///
/// It does no USB work itself: it switches off the interrupt sources that
/// fired, so they do not fire again, and wakes whoever waits on them. The
/// waiting futures read the flags, do the work, and switch the sources back
/// on. Nothing is lost in between - the flags stay set until the futures
/// clear them.
pub fn on_interrupt() {
    let r = regs();

    if r.intflag().read().eorst().bit_is_set() {
        r.intenclr().write(|w| w.eorst().set_bit());
        // A reset ends every transfer: everyone must look.
        STATE.wake_all();
    }

    let summary = r.epintsmry().read().bits();
    for ep in 0..ENDPOINTS {
        if summary & (1 << ep) == 0 {
            continue;
        }
        let flags = r.epintflag(ep).read();
        // SAFETY: EPINTENCLR has EPINTFLAG's layout; writing a flag's bit
        // disables that flag's interrupt and nothing else.
        r.epintenclr(ep).write(|w| unsafe { w.bits(flags.bits()) });

        if flags.trcpt0().bit_is_set()
            || flags.trfail0().bit_is_set()
            || flags.stall0().bit_is_set()
        {
            STATE.ep_out[ep].wake();
        }
        if flags.trcpt1().bit_is_set()
            || flags.trfail1().bit_is_set()
            || flags.stall1().bit_is_set()
        {
            STATE.ep_in[ep].wake();
        }
        if ep == 0 && flags.rxstp().bit_is_set() {
            // A SETUP packet: the bus task reads it, and any control
            // transfer in progress is abandoned.
            STATE.bus.wake();
            STATE.ep_out[0].wake();
            STATE.ep_in[0].wake();
        }
    }
}
