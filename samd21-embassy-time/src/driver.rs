//! The driver itself: the RTC's registers, the time base and the alarm.
//! Built for the chip only - the tests on the PC cover the arithmetic in
//! `arith`, and this part needs the hardware, a critical section and the
//! executor's timer queue, none of which a PC test binary has.

use core::cell::{Cell, RefCell};
use core::task::Waker;

use atsamd_hal::clock::GenericClockController;
use atsamd_hal::pac;
use critical_section::{CriticalSection, Mutex};
use embassy_time_driver::Driver;
use embassy_time_queue_utils::Queue;

use crate::arith::{
    HALF_PERIOD, Plan, compare_value, compose, may_have_reached, passed_while_arming, plan,
    ticks_to_ms, wraps,
};

struct RtcDriver {
    /// The top 32 bits of the tick count: how many times `COUNT` has wrapped.
    period: Mutex<Cell<u32>>,
    /// False until [`init`] has run. `now()` must never fault or hang, even
    /// before the hardware is running: reading `COUNT` on a disabled RTC would
    /// block for ever in the synchronisation loop.
    started: Mutex<Cell<bool>>,
    /// Every pending timer. The hardware holds only the nearest one.
    queue: Mutex<RefCell<Queue>>,
}

embassy_time_driver::time_driver_impl!(static DRIVER: RtcDriver = RtcDriver {
    period: Mutex::new(Cell::new(0)),
    started: Mutex::new(Cell::new(false)),
    queue: Mutex::new(RefCell::new(Queue::new())),
});

/// The RTC, for code that already holds the critical section or runs in the
/// RTC's own interrupt. The driver owns the peripheral from [`init`] on.
fn rtc() -> pac::Rtc {
    // SAFETY: `init` took the PAC's `Rtc` by value, so nothing else holds it.
    // Every access happens inside a critical section except a read of
    // `COUNT` in `now()`, whose request (`READREQ`) always writes the same
    // value and whose wait and read change nothing.
    unsafe { pac::Rtc::steal() }
}

fn sync(rtc: &pac::Rtc) {
    while rtc.mode0().status().read().syncbusy().bit_is_set() {}
}

/// Reads `COUNT`: request, wait for the synchronisation, collect. About
/// 180 µs, measured - which is why the driver reads it as rarely as it can,
/// and never holds the critical section through the wait when it can help it
/// (see [`Driver::now`]).
///
/// Safe to run from an interrupt that preempts another read: both wait for
/// a synchronisation requested after they started, and collect a value at
/// least that recent.
fn count(rtc: &pac::Rtc) -> u32 {
    rtc.mode0().readreq().modify(|_, w| w.rreq().set_bit());
    sync(rtc);
    rtc.mode0().count().read().bits()
}

impl RtcDriver {
    /// The wraps accounted for, and whether the counter has wrapped since
    /// without the interrupt having run: the two things a read of `COUNT`
    /// needs to become a time, through [`wraps`].
    fn wrap_state(&self, cs: CriticalSection) -> (u32, bool) {
        let pending = rtc().mode0().intflag().read().ovf().bit_is_set();
        (self.period.borrow(cs).get(), pending)
    }

    /// `now()`, with the critical section already held: for the interrupt
    /// handler and the queue, which must see time stand still while they
    /// work.
    fn now_cs(&self, cs: CriticalSection) -> u64 {
        if !self.started.borrow(cs).get() {
            return 0;
        }
        // COUNT first, then the flag: a wrap between the two leaves a read
        // from before it, in the top half, which `wraps` pairs with the old
        // period.
        let count = count(&rtc());
        let (period, pending) = self.wrap_state(cs);
        compose(wraps(period, pending, count), count)
    }

    /// Arms the compare for `at`, `now` being a read taken just before.
    /// Returns `false` when `at` is already past, which tells the caller to
    /// drain the queue again.
    fn arm(&self, at: u64, now: u64) -> bool {
        let rtc = rtc();

        match plan(at, now) {
            Plan::Past => {
                rtc.mode0().intenclr().write(|w| w.cmp0().set_bit());
                false
            }
            Plan::Beyond => {
                // Further than the counter can express before it wraps -
                // including `u64::MAX`, an empty queue. The overflow interrupt
                // comes round and looks again.
                rtc.mode0().intenclr().write(|w| w.cmp0().set_bit());
                true
            }
            Plan::Compare => {
                // Trap 1: never closer than the synchronisation horizon. The
                // read `now` came from is microseconds old, as fresh as a new
                // one, and a new one would cost another 180 µs.
                let target = compare_value(at, now as u32);

                sync(&rtc);
                // SAFETY: every 32-bit value is a valid compare value.
                rtc.mode0()
                    .comp(0)
                    .write(|w| unsafe { w.comp().bits(target) });
                rtc.mode0().intflag().write(|w| w.cmp0().set_bit());
                rtc.mode0().intenset().write(|w| w.cmp0().set_bit());

                // Trap 2: if the counter may already have passed the value
                // while the write was latching, the equality match is gone -
                // pend the interrupt so the queue is looked at again.
                if passed_while_arming(now as u32, count(&rtc), target) {
                    pac::NVIC::pend(pac::Interrupt::RTC);
                }
                true
            }
        }
    }

    /// Wakes everything that is due and arms for whatever is next.
    fn dispatch(&self, cs: CriticalSection) {
        let mut queue = self.queue.borrow(cs).borrow_mut();
        loop {
            let now = self.now_cs(cs);
            let next = queue.next_expiration(now);
            if self.arm(next, now) {
                break;
            }
        }
    }
}

impl Driver for RtcDriver {
    /// The slow part - the ~180 µs wait for `COUNT` to synchronise - runs
    /// with interrupts enabled: every `Timer` and `Ticker` calls this each
    /// time it is polled, and holding the critical section through it would
    /// delay every interrupt of the application, USB's included, by that
    /// much each time.
    ///
    /// Only the wrap state is read inside the critical section, once before
    /// `COUNT` and once after. If the counter wrapped or the interrupt ran in
    /// between, the two differ and the read starts again; if they agree,
    /// `COUNT` belongs with them. A wrap comes once every 36 hours, so the
    /// loop runs twice at most.
    fn now(&self) -> u64 {
        if !critical_section::with(|cs| self.started.borrow(cs).get()) {
            return 0;
        }
        let rtc = rtc();
        loop {
            let before = critical_section::with(|cs| self.wrap_state(cs));
            let count = count(&rtc);
            let after = critical_section::with(|cs| self.wrap_state(cs));
            if before == after {
                let (period, pending) = after;
                return compose(wraps(period, pending, count), count);
            }
        }
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        critical_section::with(|cs| {
            let changed = self.queue.borrow(cs).borrow_mut().schedule_wake(at, waker);
            // Touch the hardware only when the nearest deadline moved.
            if changed {
                self.dispatch(cs);
            }
        })
    }
}

/// Starts the RTC and the time base.
///
/// Call it once, after the clocks are configured and before the first timer
/// is awaited. Until then, time reads as zero.
///
/// `GCLK1` already runs at 32.768 kHz - `GenericClockController` set it up as
/// the DFLL's reference - and a generator can feed more than one peripheral,
/// so the RTC takes it as it is.
///
/// # Panics
///
/// If the RTC's generic clock was already configured: something else is using
/// the RTC, and the two would fight over it.
pub fn init(clocks: &mut GenericClockController, pm: &mut pac::Pm, rtc: pac::Rtc) {
    let gclk1 = clocks.gclk1();
    let _rtc_clock = clocks
        .rtc(&gclk1)
        .expect("the RTC generic clock was already configured");

    pm.apbamask().modify(|_, w| w.rtc_().set_bit());

    // Back to a known state: disabled, mode 0, prescaler 1, counter zero. The
    // board may be restarting without a power cycle - after a jump from a
    // bootloader, say - with the RTC still running from last time.
    sync(&rtc);
    rtc.mode0().ctrl().modify(|_, w| w.swrst().set_bit());
    while rtc.mode0().ctrl().read().swrst().bit_is_set() {}

    rtc.mode0().ctrl().modify(|_, w| {
        w.mode().count32();
        // One tick per clock cycle: 32 768 a second, exactly what
        // embassy-time's tick-hz-32_768 expects.
        w.prescaler().div1();
        // Do not clear the counter on a match: the counter is the time base,
        // the compare only an alarm on it.
        w.matchclr().clear_bit()
    });
    sync(&rtc);

    rtc.mode0().intflag().write(|w| {
        w.ovf().set_bit();
        w.cmp0().set_bit()
    });
    // Overflow stays enabled for good: it is what extends the counter past
    // 36 hours. The compare is armed and disarmed as timers come and go.
    rtc.mode0().intenset().write(|w| w.ovf().set_bit());

    rtc.mode0().ctrl().modify(|_, w| w.enable().set_bit());
    sync(&rtc);

    critical_section::with(|cs| DRIVER.started.borrow(cs).set(true));

    // SAFETY: the handler only touches state behind critical sections, and
    // `DRIVER` is fully initialised above.
    unsafe { pac::NVIC::unmask(pac::Interrupt::RTC) };
}

/// Drives the time base: counter overflow, and every timer deadline.
///
/// Must be called from the `RTC` interrupt handler, and from nowhere else.
/// [`bind_rtc_interrupt!`](crate::bind_rtc_interrupt) declares that handler for you.
pub fn on_interrupt() {
    critical_section::with(|cs| {
        let rtc = rtc();
        let flags = rtc.mode0().intflag().read();

        if flags.ovf().bit_is_set() {
            rtc.mode0().intflag().write(|w| w.ovf().set_bit());
            let period = DRIVER.period.borrow(cs);
            period.set(period.get().wrapping_add(1));
            // Trap 4: the flag comes before COUNT shows the wrap. Wait until
            // it does: with the flag cleared, nothing would tell a read from
            // before the wrap from one 36 hours later, and the time would
            // jump ahead by a period, then back. Bounded by the
            // synchronisation lag, about 370 µs, once every 36 hours.
            while count(&rtc) >= HALF_PERIOD {}
        }

        if flags.cmp0().bit_is_set() {
            // Trap 3: the match fired, but COUNT may still read as before it.
            // Let it catch up, or now() would report a time earlier than the
            // alarm that just rang and the queue would re-arm for the same
            // instant, over and over.
            let target = rtc.mode0().comp(0).read().bits();
            if may_have_reached(count(&rtc), target) {
                while crate::arith::before(count(&rtc), target) {}
            }
            rtc.mode0().intflag().write(|w| w.cmp0().set_bit());
        }

        DRIVER.dispatch(cs);
    })
}

/// The current tick count, 32 768 a second. The same clock as
/// `embassy_time::Instant::now()`, for code without `embassy-time` - a
/// blocking loop during bring-up, say.
#[inline]
pub fn ticks() -> u64 {
    embassy_time_driver::now()
}

/// Milliseconds since [`init`], exact to the millisecond.
///
/// Monotonic, and unrelated to wall-clock time. A value lower than one seen
/// earlier, by someone else, means the board restarted.
#[inline]
pub fn uptime_ms() -> u64 {
    ticks_to_ms(ticks())
}
