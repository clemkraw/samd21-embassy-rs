//! The driver's arithmetic, kept apart from the registers so that it can be
//! tested on a PC: wrap-around comparisons, where to put the compare, and
//! ticks to milliseconds.

/// How far a read of `COUNT` may lag the counter, in ticks: two
/// synchronisation periods of five to six RTC cycles.
pub(crate) const SYNC_SLACK: u32 = 12;

/// Half the 32-bit counter's range.
pub(crate) const HALF_PERIOD: u32 = 0x8000_0000;

/// `a < b` on the 32-bit counter, correct across a wrap, provided the two are
/// less than half a period (18 hours) apart - the only regime the driver
/// works in.
#[inline]
pub(crate) fn before(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) >= HALF_PERIOD
}

/// How many wraps a read of `COUNT` goes with: `period` accounted for, and
/// `pending` whether the overflow flag was up when `count` was read - the
/// counter has wrapped and the interrupt that accounts for it has not run.
///
/// With the flag up, the read may still show the counter *before* the wrap:
/// the flag comes first, and the synchronised `COUNT` catches up a few ticks
/// later (atsamd-hal's RTIC backend waits for this too). Such a read is in
/// the top half of the range, where a read after the wrap cannot be while
/// the flag is still up - that would take 18 hours - so the two are told
/// apart by the value alone.
#[inline]
pub(crate) fn wraps(period: u32, pending: bool, count: u32) -> u32 {
    if pending && count < HALF_PERIOD {
        period.wrapping_add(1)
    } else {
        period
    }
}

/// The 64-bit time from the wrap count and the hardware counter.
#[inline]
pub(crate) fn compose(period: u32, count: u32) -> u64 {
    (u64::from(period) << 32) | u64::from(count)
}

/// What to do with the nearest deadline.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Already due: wake it now, and look at the queue again.
    Past,
    /// Beyond what the 32-bit compare can express from here - or no deadline
    /// at all (`u64::MAX`). The overflow interrupt will look again.
    Beyond,
    /// Arm the compare.
    Compare,
}

pub(crate) fn plan(at: u64, now: u64) -> Plan {
    if at <= now {
        Plan::Past
    } else if at - now >= 1u64 << 32 {
        Plan::Beyond
    } else {
        Plan::Compare
    }
}

/// The compare value for `at`, given a fresh read of `COUNT`: `at` itself,
/// unless it is within the synchronisation horizon of that read, where an
/// equality match might already be behind the counter when the write lands.
/// Then as close as is safe.
pub(crate) fn compare_value(at: u64, count: u32) -> u32 {
    // The low 32 bits: `plan` has ruled out anything a wrap or more away.
    let target = at as u32;
    if target.wrapping_sub(count) < SYNC_SLACK {
        count.wrapping_add(SYNC_SLACK)
    } else {
        target
    }
}

/// Whether the counter may already have reached `target`, given a read that
/// can lag it by up to [`SYNC_SLACK`]. For a compare that just fired, where
/// the read and the target are ticks apart: the comparison holds only within
/// half a period.
#[inline]
pub(crate) fn may_have_reached(read: u32, target: u32) -> bool {
    !before(read.wrapping_add(SYNC_SLACK), target)
}

/// Whether the counter may have passed `target` while the compare was being
/// armed: `now` is the read the target was computed from, `read` one taken
/// after the write.
///
/// Measured from `now`, not by [`before`]: an alarm may be armed up to a full
/// period ahead, 36 hours, and beyond half of that a plain comparison says
/// "already passed" every time - the interrupt would be pended, the alarm
/// armed again, and the chip would do nothing else for hours. From `now`,
/// the time elapsed is microseconds and the distance to the target anything
/// up to a period, and both are compared as the plain numbers they are.
#[inline]
pub(crate) fn passed_while_arming(now: u32, read: u32, target: u32) -> bool {
    read.wrapping_sub(now).saturating_add(SYNC_SLACK) >= target.wrapping_sub(now)
}

/// Ticks to milliseconds, exact to the millisecond. 1000 / 32768 reduces to
/// 125 / 4096: multiplying first keeps the precision, and it stays integer on
/// a core with no FPU. Overflows after 4.5 million years.
#[inline]
pub(crate) fn ticks_to_ms(ticks: u64) -> u64 {
    ticks * 125 / 4096
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_holds_across_the_wrap() {
        assert!(before(1, 2));
        assert!(!before(2, 1));
        assert!(!before(5, 5));
        assert!(before(u32::MAX, 0), "0 comes right after u32::MAX");
        assert!(before(u32::MAX - 10, 10));
        assert!(!before(10, u32::MAX - 10));
    }

    #[test]
    fn compose_puts_the_wraps_on_top() {
        assert_eq!(compose(0, 7), 7);
        assert_eq!(compose(1, 0), 1 << 32);
        assert_eq!(compose(3, u32::MAX), (4u64 << 32) - 1);
    }

    #[test]
    fn a_read_around_the_wrap_gets_the_right_period() {
        // No wrap pending: the period as it is.
        assert_eq!(wraps(7, false, 5), 7);
        assert_eq!(wraps(7, false, u32::MAX), 7);
        // The counter wrapped, the interrupt has not run, the read shows it.
        assert_eq!(wraps(7, true, 3), 8);
        // The counter wrapped, but the read is from just before: it goes
        // with the period before the wrap, not after - not 36 hours ahead.
        assert_eq!(wraps(7, true, u32::MAX - 4), 7);
        assert_eq!(wraps(7, true, HALF_PERIOD), 7);
        // Across the last period.
        assert_eq!(wraps(u32::MAX, true, 0), 0);
        // Time read through the wrap never goes backwards.
        let reads = [
            (false, u32::MAX - 20),
            (true, u32::MAX - 6), // flag up, COUNT not caught up
            (true, 2),            // caught up, interrupt not run yet
            (false, 9),           // interrupt ran: period 8
        ];
        let mut period = 7;
        let mut last = 0;
        for (pending, count) in reads {
            if !pending && count < HALF_PERIOD {
                period = 8;
            }
            let t = compose(wraps(period, pending, count), count);
            assert!(t > last, "{t} after {last}");
            last = t;
        }
    }

    #[test]
    fn plan_sorts_deadlines() {
        assert_eq!(plan(100, 100), Plan::Past);
        assert_eq!(plan(99, 100), Plan::Past);
        assert_eq!(plan(101, 100), Plan::Compare);
        assert_eq!(plan(100 + (1 << 32) - 1, 100), Plan::Compare);
        assert_eq!(plan(100 + (1 << 32), 100), Plan::Beyond);
        assert_eq!(plan(u64::MAX, 100), Plan::Beyond, "an empty queue");
    }

    #[test]
    fn a_distant_deadline_is_armed_as_it_is() {
        assert_eq!(compare_value(1_000, 100), 1_000);
        // Same low 32 bits, one wrap later in the 64-bit time.
        assert_eq!(compare_value((1 << 32) + 1_000, 100), 1_000);
    }

    #[test]
    fn a_deadline_inside_the_horizon_is_pushed_past_it() {
        assert_eq!(compare_value(105, 100), 100 + SYNC_SLACK);
        assert_eq!(compare_value(100, 100), 100 + SYNC_SLACK);
        assert_eq!(
            compare_value(100 + u64::from(SYNC_SLACK), 100),
            100 + SYNC_SLACK
        );
    }

    #[test]
    fn the_horizon_is_pushed_across_the_wrap() {
        let count = u32::MAX - 3;
        let at = u64::from(u32::MAX) + 2; // 6 ticks after `count`, past the wrap
        assert_eq!(compare_value(at, count), count.wrapping_add(SYNC_SLACK));
        assert_eq!(compare_value(at, count), 8);
    }

    #[test]
    fn a_read_within_the_slack_may_have_reached_the_target() {
        assert!(may_have_reached(1_000, 1_000));
        assert!(may_have_reached(1_000 - SYNC_SLACK, 1_000));
        assert!(!may_have_reached(1_000 - SYNC_SLACK - 1, 1_000));
        assert!(may_have_reached(2_000, 1_000), "already past");
        assert!(may_have_reached(u32::MAX - 5, 3), "across the wrap");
    }

    /// Ticks in `hours`.
    fn hours(hours: f64) -> u64 {
        (hours * 3_600.0 * 32_768.0) as u64
    }

    #[test]
    fn a_long_deadline_is_not_taken_for_a_passed_one() {
        // Arming reads COUNT again a few ticks after `now`; the deadline is
        // hours away, up to the last tick a compare can express.
        for now in [0, 123_456_789, u32::MAX - 100] {
            let read = now.wrapping_add(6);
            for h in [0.5, 18.0, 18.3, 20.0, 24.0, 36.0, 36.4] {
                let at = u64::from(now) + hours(h);
                assert_eq!(plan(at, u64::from(now)), Plan::Compare, "{h} h");
                let target = compare_value(at, now);
                assert!(!passed_while_arming(now, read, target), "{h} h from {now}");
            }
            let last = u64::from(now) + (1 << 32) - 1;
            let target = compare_value(last, now);
            assert!(
                !passed_while_arming(now, read, target),
                "a period less a tick"
            );
        }
    }

    #[test]
    fn a_deadline_reached_while_arming_is_caught() {
        let now = 1_000;
        // The nearest a target can be: the horizon, from `now`.
        let target = compare_value(u64::from(now) + 1, now);
        assert!(
            passed_while_arming(now, now, target),
            "within the slack of the read"
        );
        assert!(passed_while_arming(now, now + 200, target), "well past it");
        assert!(!passed_while_arming(now, now, now + SYNC_SLACK + 1));
        assert!(passed_while_arming(now, now + 1, now + SYNC_SLACK + 1));
        // Across the wrap.
        let now = u32::MAX - 3;
        let target = compare_value(u64::from(now) + 5, now);
        assert!(passed_while_arming(now, now.wrapping_add(20), target));
        assert!(!passed_while_arming(now, now, now.wrapping_add(100)));
    }

    #[test]
    fn ticks_to_ms_is_exact() {
        assert_eq!(ticks_to_ms(0), 0);
        assert_eq!(ticks_to_ms(32), 0, "under a millisecond");
        assert_eq!(ticks_to_ms(33), 1);
        assert_eq!(ticks_to_ms(32_768), 1_000);
        assert_eq!(ticks_to_ms(32_768 * 3_600), 3_600_000);
        assert_eq!(ticks_to_ms(49_152), 1_500, "the stations' heartbeat");
    }
}
