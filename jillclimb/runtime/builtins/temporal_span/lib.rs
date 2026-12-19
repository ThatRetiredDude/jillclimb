//! Signed Temporal differences and relative rounding between two endpoints.

#![no_std]

use jillclimb_binary::from_int64;
use jillclimb_calendar_math::DateDuration;
use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{Calendar, Date, DateTime, Instant, NS_PER_DAY, Overflow, Zone};
use jillclimb_temporal_math::{Increment, Rounding, fraction, round};

/// Epoch coordinates use the receiver's zone, or the plain ISO timeline.
/// Plain date-times may extend past the corresponding Instant endpoints.
pub struct Span {
    calendar: Calendar,
    zone: Option<Zone>,
    start: DateTime,
    origin: i128,
    destination: i128,
}

impl Span {
    pub fn plain(start: DateTime, end: DateTime, calendar: Calendar) -> Self {
        Self {
            calendar,
            zone: None,
            start,
            origin: start.nanoseconds(),
            destination: end.nanoseconds(),
        }
    }

    pub fn zoned(start: Instant, end: Instant, zone: Zone, calendar: Calendar) -> Option<Self> {
        Some(Self {
            calendar,
            zone: Some(zone),
            start: zone.local(start)?,
            origin: start.nanoseconds(),
            destination: end.nanoseconds(),
        })
    }

    /// The caller validates unit groups and rounding options even for
    /// equal endpoints. `precision` is month, day, or nanosecond.
    pub fn difference(
        &self,
        largest: Unit,
        rounding: Rounding,
        precision: Unit,
    ) -> Option<Duration> {
        if largest > Unit::Day {
            return rounding.difference(self.elapsed()?, largest);
        }
        if self.zone.is_none() && self.origin == self.destination {
            return Duration::new([0.; 10]);
        }
        let mut diff = self.split(largest)?;
        if precision == Unit::Month {
            diff.date.days = 0;
            diff.date.weeks = 0;
        }
        if precision == rounding.unit && rounding.increment == Increment::ONE {
            return diff.duration();
        }
        let nudge = if self.irregular(rounding.unit) {
            self.calendar_round(diff.date, rounding)?
        } else if self.zone.is_some() {
            self.zoned_round(diff, rounding)?
        } else {
            self.fixed_round(diff, rounding)?
        };
        if nudge.expanded && !matches!(rounding.unit, Unit::Week | Unit::Year) {
            self.bubble(nudge, largest, rounding.unit.min(Unit::Day))?
                .duration()
        } else {
            nudge.diff.duration()
        }
    }

    pub fn total(&self, unit: Unit) -> Option<f64> {
        if self.zone.is_none() && self.origin == self.destination {
            return Some(0.);
        }
        if !self.irregular(unit) {
            return fraction(self.elapsed()?, unit.nanoseconds()?);
        }
        let diff = self.split(unit)?;
        let window = self.window(diff.date, unit, Increment::ONE)?;
        if self.destination == window.inner.ns {
            return Some(from_int64(window.count));
        }
        // The denominator spans one calendar unit, at most a year. Keep
        // the completed units and signed fractional part exact until division.
        let size = window
            .outer
            .ns
            .checked_sub(window.inner.ns)?
            .checked_abs()?;
        let partial = self.destination.checked_sub(window.inner.ns)?;
        let numerator = i128::from(window.count)
            .checked_mul(size)?
            .checked_add(partial)?;
        fraction(numerator, i64::try_from(size).ok()?)
    }

    const fn elapsed(&self) -> Option<i128> {
        self.destination.checked_sub(self.origin)
    }

    fn irregular(&self, unit: Unit) -> bool {
        unit < Unit::Day || (unit == Unit::Day && self.zone.is_some())
    }

    const fn sign(&self) -> i64 {
        if self.destination < self.origin {
            -1
        } else {
            1
        }
    }

    fn at(&self, date: Date) -> Option<i128> {
        let wall = DateTime {
            date,
            time: self.start.time,
        };
        match self.zone {
            Some(zone) => Some(zone.instant(wall)?.nanoseconds()),
            None => Some(wall.nanoseconds()),
        }
    }

    /// Split at the last whole date unit before the destination, keeping
    /// the remainder in nanoseconds. No walking the intervening dates.
    fn split(&self, largest: Unit) -> Option<Difference> {
        let elapsed = self.elapsed()?;
        let Some(zone) = self.zone else {
            let day = i128::from(NS_PER_DAY);
            let days = i64::try_from(elapsed.checked_div(day)?).ok()?;
            let end = shift(self.start.date, days)?;
            return Some(Difference {
                date: DateDuration::until(self.calendar, self.start.date, end, largest)?,
                time: elapsed.checked_rem(day)?,
            });
        };
        let end = zone.local(Instant::new(self.destination)?)?;
        let clock_only = Difference {
            date: DateDuration::default(),
            time: elapsed,
        };
        // A backward offset change across midnight can reverse the local
        // date ordering. No whole calendar day has elapsed in that case.
        // TODO(anp) revisit these fold cases when TC39 resolves #3311.
        if self.start.date == end.date || (end.date > self.start.date) != (elapsed > 0) {
            return Some(clock_only);
        }
        // DifferenceZonedDateTime permits two forward corrections. In a
        // backward fold across midnight, even the next date's compatible
        // clock reading can precede the target. Allow a second correction
        // there if the specified single backward correction fails.
        let direction = self.sign().checked_neg()?;
        let clock_delta = end
            .time
            .nanoseconds()
            .checked_sub(self.start.time.nanoseconds())?;
        let first = i64::from(clock_delta.signum() == direction);
        for correction in first..=2 {
            let date = shift(end.date, correction.checked_mul(direction)?)?;
            let time = self.destination.checked_sub(self.at(date)?)?;
            if time.signum() != i128::from(direction) {
                let date = DateDuration::until(self.calendar, self.start.date, date, largest)?;
                return Some(Difference { date, time });
            }
            // Compatible disambiguation of the origin picked an earlier
            // occurrence, overshooting the destination when going backwards.
            if date == self.start.date {
                return Some(clock_only);
            }
        }
        None
    }

    /// `ComputeNudgeWindow` preserves larger calendar units. A constrained
    /// month end or a clock change can require shifting the window once.
    fn window(&self, date: DateDuration, unit: Unit, increment: Increment) -> Option<Window> {
        let whole = if unit == Unit::Week {
            let months = DateDuration {
                days: 0,
                weeks: 0,
                ..date
            };
            let from = months.add_to(self.calendar, self.start.date, Overflow::Constrain)?;
            let to = shift(from, date.days)?;
            let extra = DateDuration::until(self.calendar, from, to, Unit::Week)?;
            date.weeks.checked_add(extra.weeks)?
        } else {
            field(date, unit)?
        };
        let increment = i64::from(increment.get());
        let step = increment.checked_mul(self.sign())?;
        let mut count = whole.checked_sub(whole.checked_rem(increment)?)?;
        let mut inner = self.bound(date, unit, count)?;
        for shifted in [false, true] {
            let next = count.checked_add(step)?;
            let outer = self.bound(date, unit, next)?;
            if (inner.ns.min(outer.ns)..=inner.ns.max(outer.ns)).contains(&self.destination) {
                return Some(Window {
                    inner,
                    outer,
                    count,
                    shifted,
                });
            }
            // A skipped date can collapse the interval. Non-exact totals
            // would need a convention for fractions of that missing day.
            // TODO(anp) revisit when TC39 resolves #3310 and #3336.
            if inner.ns == outer.ns {
                return None;
            }
            // Gaps and folds can put a day or week boundary before the
            // destination. Use the adjacent interval to contain it.
            count = next;
            inner = outer;
        }
        None
    }

    fn bound(&self, base: DateDuration, unit: Unit, count: i64) -> Option<Bound> {
        let date = match unit {
            Unit::Year => DateDuration {
                years: count,
                ..DateDuration::default()
            },
            Unit::Month => DateDuration {
                months: count,
                weeks: 0,
                days: 0,
                ..base
            },
            Unit::Week => DateDuration {
                weeks: count,
                days: 0,
                ..base
            },
            Unit::Day => DateDuration {
                days: count,
                ..base
            },
            Unit::Hour
            | Unit::Minute
            | Unit::Second
            | Unit::Millisecond
            | Unit::Microsecond
            | Unit::Nanosecond => return None,
        };
        // Preserve the exact origin in a fold. A zero *smallest* field
        // alone is insufficient when any larger field is nonzero.
        let ns = if date == DateDuration::default() {
            self.origin
        } else {
            self.at(date.add_to(self.calendar, self.start.date, Overflow::Constrain)?)?
        };
        Some(Bound { date, ns })
    }

    fn calendar_round(&self, date: DateDuration, rounding: Rounding) -> Option<Nudge> {
        let window = self.window(date, rounding.unit, rounding.increment)?;
        let left = self.destination.abs_diff(window.inner.ns);
        let right = self.destination.abs_diff(window.outer.ns);
        let odd = window
            .count
            .checked_div(i64::from(rounding.increment.get()))?
            & 1
            != 0;
        // A skipped date can make the two bounds coincide. The exact
        // inner unit already describes the destination in that case.
        let up = left != 0
            && (right == 0
                || rounding
                    .mode
                    .increase(self.sign() < 0, left.cmp(&right), odd));
        let chosen = if up { window.outer } else { window.inner };
        Some(Nudge {
            diff: Difference {
                date: chosen.date,
                time: 0,
            },
            ns: chosen.ns,
            expanded: window.shifted || up,
        })
    }

    fn fixed_round(&self, mut diff: Difference, rounding: Rounding) -> Option<Nudge> {
        let day = i128::from(NS_PER_DAY);
        let time = i128::from(diff.date.days)
            .checked_mul(day)?
            .checked_add(diff.time)?;
        let rounded = round(time, rounding.step()?, rounding.mode)?;
        let days = rounded.checked_div(day)?;
        let delta = days.checked_sub(time.checked_div(day)?)?;
        diff.date.days = i64::try_from(days).ok()?;
        diff.time = rounded.checked_rem(day)?;
        Some(Nudge {
            diff,
            ns: self.destination.checked_add(rounded.checked_sub(time)?)?,
            expanded: delta.signum() == time.signum(),
        })
    }

    fn zoned_round(&self, mut diff: Difference, rounding: Rounding) -> Option<Nudge> {
        let sign = self.sign();
        let date = diff
            .date
            .add_to(self.calendar, self.start.date, Overflow::Constrain)?;
        let start = self.at(date)?;
        let end = self.at(shift(date, sign)?)?;
        let step = rounding.step()?;
        let exact = diff.time == 0;
        diff.time = round(diff.time, step, rounding.mode)?;
        let beyond = diff.time.checked_sub(end.checked_sub(start)?)?;
        let expanded = !exact && (beyond == 0 || beyond.signum() == i128::from(sign));
        let ns = if expanded {
            diff.date.days = diff.date.days.checked_add(sign)?;
            // A zone change need not be a multiple of the rounding step.
            diff.time = round(beyond, step, rounding.mode)?;
            end.checked_add(diff.time)?
        } else {
            start.checked_add(diff.time)?
        };
        Some(Nudge { diff, ns, expanded })
    }

    /// Propagate a carry only upon reaching a larger unit's true endpoint.
    /// Weeks are used only if the largest unit is itself a week.
    fn bubble(&self, nudge: Nudge, largest: Unit, smallest: Unit) -> Option<Difference> {
        let mut diff = nudge.diff;
        for unit in [Unit::Week, Unit::Month, Unit::Year] {
            if unit < largest || unit >= smallest || (unit == Unit::Week && largest != unit) {
                continue;
            }
            let count = field(diff.date, unit)?.checked_add(self.sign())?;
            let bound = self.bound(diff.date, unit, count)?;
            let beyond = nudge.ns.checked_sub(bound.ns)?;
            if beyond != 0 && beyond.signum() != i128::from(self.sign()) {
                break;
            }
            diff = Difference {
                date: bound.date,
                time: 0,
            };
        }
        Some(diff)
    }
}

struct Difference {
    date: DateDuration,
    time: i128,
}

impl Difference {
    fn duration(self) -> Option<Duration> {
        // In a zoned difference the hour count can exceed 23 even when
        // there are days. Preserve the two fields independently.
        let head = self.date.head();
        let mut tail = Duration::balance(head, self.time, Unit::Hour)?.split().1;
        let [days, ..] = &mut tail;
        *days = from_int64(self.date.days);
        Duration::join(head, tail)
    }
}

struct Nudge {
    diff: Difference,
    ns: i128,
    expanded: bool,
}

struct Window {
    inner: Bound,
    outer: Bound,
    count: i64,
    shifted: bool,
}

struct Bound {
    date: DateDuration,
    ns: i128,
}

const fn field(date: DateDuration, unit: Unit) -> Option<i64> {
    match unit {
        Unit::Year => Some(date.years),
        Unit::Month => Some(date.months),
        Unit::Week => Some(date.weeks),
        Unit::Day => Some(date.days),
        Unit::Hour
        | Unit::Minute
        | Unit::Second
        | Unit::Millisecond
        | Unit::Microsecond
        | Unit::Nanosecond => None,
    }
}

fn shift(date: Date, days: i64) -> Option<Date> {
    let day = i64::from(date.epoch_days()).checked_add(days)?;
    Some(Date::from_epoch_days(i32::try_from(day).ok()?))
}
