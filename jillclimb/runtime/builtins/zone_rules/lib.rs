//! UTC offsets and transitions for named time zones. Instants and local
//! date-times use nanoseconds from the Unix epoch, ignoring leap seconds.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_time_zone::Zone;

const SECOND: i128 = 1_000_000_000;
const DAY: i128 = 86_400 * SECOND;
const CYCLE: i128 = 146_097 * DAY;
static CHANGES: &[Row] = include_bytes!("changes.bin").as_chunks::<12>().0;
static TABLES: Tables = include!("tables.in");

/// An immutable history followed by a repeating Gregorian cycle.
#[derive(Clone, Copy)]
pub struct Rules {
    data: &'static Offsets,
}

impl Rules {
    /// Every valid token has an entry. The generator enumerates tokens from
    /// the same version of `time_zone` and checks coverage before emission.
    pub fn new(zone: Zone) -> Self {
        Self {
            data: TABLES
                .zones
                .get(usize::from(zone.token()))
                .unwrap_or(&Offsets {
                    initial: 0,
                    standard: &[],
                    history: &[],
                    cycle: &[],
                }),
        }
    }

    /// The offset to add to UTC. Historical offsets may include seconds.
    pub fn offset_seconds(self, epoch_ns: i128) -> i32 {
        self.span(epoch_ns).offset
    }

    /// The IANA Zone's standard offset, before any signed daylight
    /// adjustment. It can change even when the wall clock does not.
    pub fn standard_seconds(self, epoch_ns: i128) -> i32 {
        let standard = self.data.standard;
        let count = standard.partition_point(|row| Change::read(row).instant <= epoch_ns);
        if let Some(row) = standard.get(..count).and_then(|past| past.last()) {
            Change::read(row).offset
        } else {
            self.data.initial
        }
    }

    /// First offset change strictly later than the instant. The caller
    /// applies its representable range to the returned instant.
    pub fn next_transition(self, epoch_ns: i128) -> Option<i128> {
        self.span(epoch_ns).next.map(|change| change.instant)
    }

    /// Last offset change strictly earlier than the instant.
    pub fn previous_transition(self, epoch_ns: i128) -> Option<i128> {
        self.span(epoch_ns.checked_sub(1)?).since
    }

    /// Invert a local date-time without clipping or disambiguation. The
    /// search window must fit i128, including a day on either side.
    pub fn possible(self, local_ns: i128) -> Option<Possible> {
        // Verified at generation: offsets have magnitude less than a day
        // and any two successive changes are more than two days apart.
        let start = local_ns.checked_sub(DAY)?;
        let end = local_ns.checked_add(DAY)?;
        let span = self.span(start);
        let first = local_ns.checked_sub(i128::from(span.offset).checked_mul(SECOND)?)?;
        let Some(next) = span.next else {
            return Some(Possible::Single(first));
        };
        if next.instant >= end {
            return Some(Possible::Single(first));
        }
        let second = local_ns.checked_sub(i128::from(next.offset).checked_mul(SECOND)?)?;
        Some(match (first < next.instant, second >= next.instant) {
            (true, false) => Possible::Single(first),
            (false, true) => Possible::Single(second),
            (true, true) => Possible::Pair(first, second),
            (false, false) => Possible::Gap {
                before: span.offset,
                after: next.offset,
                transition: next.instant,
            },
        })
    }

    fn span(self, epoch_ns: i128) -> Span {
        let data = self.data;
        let repeating = epoch_ns >= TABLES.start && !data.cycle.is_empty();
        let (rows, shift) = if repeating {
            // Both start and period are positive. The shift is in [0,epoch_ns].
            let elapsed = epoch_ns.saturating_sub(TABLES.start);
            (
                data.cycle,
                elapsed.saturating_sub(elapsed.rem_euclid(CYCLE)),
            )
        } else {
            (data.history, 0)
        };
        let reference = epoch_ns.saturating_sub(shift);
        let count = rows.partition_point(|row| Change::read(row).instant <= reference);
        let (past, future) = rows.split_at(count);
        let current = if let Some(row) = past.last() {
            Change::read(row).shift(shift)
        } else if shift > 0 {
            data.cycle
                .last()
                .and_then(|row| Change::read(row).shift(shift.saturating_sub(CYCLE)))
        } else if repeating {
            data.history.last().map(Change::read)
        } else {
            None
        };
        let next = if let Some(row) = future.first() {
            Change::read(row).shift(shift)
        } else if repeating {
            data.cycle
                .first()
                .and_then(|row| Change::read(row).shift(shift.checked_add(CYCLE)?))
        } else {
            data.cycle.first().map(Change::read)
        };
        Span {
            offset: current.map_or(data.initial, |change| change.offset),
            since: current.map(|change| change.instant),
            next,
        }
    }
}

/// A local date-time has one instant, two in chronological order, or none.
/// For a gap, both offsets are in seconds and the transition is the first
/// instant with the new offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Possible {
    Single(i128),
    Pair(i128, i128),
    Gap {
        before: i32,
        after: i32,
        transition: i128,
    },
}

struct Span {
    offset: i32,
    since: Option<i128>,
    next: Option<Change>,
}

#[derive(Clone, Copy)]
struct Change {
    instant: i128,
    offset: i32,
}

impl Change {
    fn read(row: &Row) -> Self {
        let [time @ .., b0, b1, b2, b3] = *row;
        Self {
            instant: i128::from(i64::from_le_bytes(time)).saturating_mul(SECOND),
            offset: i32::from_le_bytes([b0, b1, b2, b3]),
        }
    }

    fn shift(self, shift: i128) -> Option<Self> {
        Some(Self {
            instant: self.instant.checked_add(shift)?,
            ..self
        })
    }
}

type Row = [u8; 12];

struct Tables {
    start: i128,
    zones: &'static [Offsets],
}

struct Offsets {
    initial: i32,
    standard: &'static [Row],
    history: &'static [Row],
    cycle: &'static [Row],
}

// Evaluated only within TABLES. Invalid generated bounds fail compilation.
const fn rows(start: usize, end: usize) -> &'static [Row] {
    CHANGES.split_at(end).0.split_at(start).1
}
