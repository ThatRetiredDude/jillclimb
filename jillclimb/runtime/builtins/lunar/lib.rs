//! Arithmetic and recorded lunar calendars. No clock, localization service or
//! astronomical ephemeris is consulted during evaluation.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_gregorian::Date;

const HIJRI_EPOCH: i64 = -492_148; // Gregorian 0622-07-19.
const HIJRI_CYCLE: i64 = 10_631; // Thirty years with eleven leap days.
static TABLES: Tables = include!("tables.in");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lunar {
    Chinese,
    Dangi,
    IslamicCivil,
    IslamicTbla,
    UmAlQura,
}

impl Lunar {
    /// Chinese and Dangi use the ISO year of their new year. Hijri calendars
    /// use a continuous year number, with 1 BH represented by zero.
    pub fn year(self, year: i32) -> Year {
        let table = match self {
            Self::Chinese => TABLES.china,
            Self::Dangi => TABLES.korea,
            Self::UmAlQura => TABLES.ummalqura,
            Self::IslamicCivil | Self::IslamicTbla => &[],
        };
        if let Some(first) = table.first()
            && let Ok(index) = usize::try_from(year.saturating_sub(first.year))
            && let Some(entry) = table.get(index)
        {
            return *entry;
        }
        match self {
            Self::Chinese | Self::Dangi => Mean::new(year, self).year(year),
            Self::IslamicCivil | Self::IslamicTbla | Self::UmAlQura => self.hijri(year),
        }
    }

    /// The serial month at the start of a year. Only differences within
    /// a calendar are meaningful.
    pub fn months_before_year(self, year: i32) -> i64 {
        self.year(year).serial
    }

    pub fn at(self, date: Date) -> Year {
        let day = i64::from(date.epoch_days());
        let estimate = match self {
            Self::Chinese | Self::Dangi => date.fields().year,
            Self::IslamicCivil | Self::IslamicTbla | Self::UmAlQura => {
                // Invert floor((10631 * (year - 1) + 14) / 30). For any
                // i32 epoch day the resulting year is within ±6,100,000.
                let elapsed = day.saturating_sub(self.epoch());
                let years = elapsed
                    .saturating_mul(30)
                    .saturating_add(15)
                    .div_euclid(HIJRI_CYCLE);
                i32::try_from(years).unwrap_or_default().saturating_add(1)
            }
        };
        // Chinese and Dangi years start in January or February. Recorded
        // Hijri starts differ from the tabular date by at most one day.
        let year = self.year(estimate);
        if day < year.start {
            self.year(estimate.saturating_sub(1))
        } else if day.saturating_sub(year.start) >= i64::from(year.days()) {
            self.year(estimate.saturating_add(1))
        } else {
            year
        }
    }

    const fn epoch(self) -> i64 {
        if matches!(self, Self::IslamicTbla) {
            HIJRI_EPOCH - 1
        } else {
            HIJRI_EPOCH
        }
    }

    // Outside the recorded AH 1300..=1600 interval Umm al-Qura uses civil
    // Hijri rules. Both endpoints join the tabular calendar exactly.
    fn hijri(self, year: i32) -> Year {
        let scaled = i64::from(year)
            .saturating_sub(1)
            .saturating_mul(HIJRI_CYCLE)
            .saturating_add(14);
        let start = self.epoch().saturating_add(scaled.div_euclid(30));
        let leap = scaled.rem_euclid(30) >= 19;
        Year {
            year,
            start,
            leap_month: None,
            serial: i64::from(year).saturating_mul(12),
            long: if leap { 0x0d55 } else { 0x0555 },
        }
    }
}

/// A complete lunar year. `start` is the epoch day of its first new moon.
/// A leap month, if present, has a one-based ordinal within the year.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Year {
    pub year: i32,
    pub start: i64,
    pub leap_month: Option<u32>,
    serial: i64,
    long: u16,
}

impl Year {
    pub const fn months(self) -> u32 {
        if self.leap_month.is_some() { 13 } else { 12 }
    }

    pub const fn days(self) -> u32 {
        self.months()
            .saturating_mul(29)
            .saturating_add(self.long.count_ones())
    }

    pub fn length(self, month: u32) -> Option<u32> {
        if !(1..=self.months()).contains(&month) {
            return None;
        }
        let bit = self.long.unbounded_shr(month.saturating_sub(1)) & 1;
        Some(29u32.saturating_add(u32::from(bit)))
    }
}

struct Tables {
    china: &'static [Year],
    korea: &'static [Year],
    ummalqura: &'static [Year],
}

/// Outside the recorded 1900..=2102 interval we use a mean lunisolar
/// calendar to approximate unrecorded years.
/// Major solar terms are separated by 1/12 of a mean Gregorian year.
/// The first month contains Rain Water. A month with no major term repeats
/// the preceding month's number. The model joins both ends of each table.
struct Mean {
    term: i64,
    phase: i64,
}

impl Mean {
    // Centiseconds relative to 1900-01-31. Even i32::MIN years span fewer
    // than 6.8e18 ticks. All intermediate values fit in i64.
    const DAY: i64 = 8_640_000;
    const TERM: i64 = 262_974_600;
    const MOON: i64 = 255_144_288; // 29.530588853 days to nearest centisecond.

    fn new(year: i32, calendar: Lunar) -> Self {
        // New moon on 1900-01-31 at 01:22:38 UTC. Place the first solar
        // term at local noon on February 19 in China, one hour later in Korea.
        let extra = if calendar == Lunar::Dangi { 360_000 } else { 0 };
        let term = i64::from(year)
            .saturating_sub(1900)
            .saturating_mul(12 * Self::TERM)
            .saturating_add(168_480_000)
            .saturating_add(extra);
        Self {
            term,
            phase: 3_375_800i64.saturating_add(extra),
        }
    }

    fn year(&self, year: i32) -> Year {
        let serial = self.containing(0);
        let mut result = Year {
            year,
            start: self.day(serial),
            leap_month: None,
            serial,
            long: 0,
        };
        // Solar terms are 30 or 31 days apart. No 29- or 30-day month
        // can contain two. Hence a year with 13 months has one skipped
        // ordinal in the sequence of months containing the terms.
        if self.containing(12).saturating_sub(serial) == 13 {
            for i in 1..=12u32 {
                if self.containing(i).saturating_sub(serial) > i64::from(i) {
                    result.leap_month = Some(i.saturating_add(1));
                    break;
                }
            }
        }
        let mut previous = result.start;
        for i in 0..result.months() {
            let next = self.day(serial.saturating_add(i64::from(i)).saturating_add(1));
            if next.saturating_sub(previous) == 30 {
                result.long |= 1u16.unbounded_shl(i);
            }
            previous = next;
        }
        result
    }

    // A solar term on the day of a new moon belongs to the new month,
    // regardless of the order of the two events during that day.
    fn containing(&self, index: u32) -> i64 {
        let term = self
            .term
            .saturating_add(i64::from(index).saturating_mul(Self::TERM));
        let last_tick = term
            .saturating_sub(term.rem_euclid(Self::DAY))
            .saturating_add(Self::DAY - 1);
        last_tick.saturating_sub(self.phase).div_euclid(Self::MOON)
    }

    const fn day(&self, serial: i64) -> i64 {
        serial
            .saturating_mul(Self::MOON)
            .saturating_add(self.phase)
            .div_euclid(Self::DAY)
            .saturating_sub(25_537)
    }
}
