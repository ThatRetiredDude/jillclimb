//! Continuous years and ordinal months for arithmetic and recorded calendars.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_gregorian::Date;

pub use jillclimb_lunar::Lunar;

const COPTIC: i64 = -615_558; // ISO 0284-08-29
const PERSIAN: i64 = -492_268; // ISO 0622-03-21
const HEBREW: i64 = -2_092_590; // ISO -003760-09-07

/// A rule assigns month lengths and a first epoch day to every arithmetic year.
/// Offsets translate arithmetic years to Gregorian or Coptic years.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rule {
    Gregorian(i16),
    Alexandrian(i16),
    Indian,
    Persian,
    Hebrew,
    Lunar(Lunar),
}

impl Rule {
    pub fn year(self, number: i32) -> Year {
        // The products below fit in i64 even at i32 year endpoints.
        let y = i64::from(number);
        let (start, days) = match self {
            Self::Gregorian(offset) => gregorian_year(number, offset),
            Self::Indian => {
                // March 21 in an ISO leap year, March 22 otherwise.
                let (first, days) = gregorian_year(number, 78);
                (first.saturating_add(80), days)
            }
            Self::Alexandrian(offset) => {
                let y = y.saturating_add(i64::from(offset));
                let start = COPTIC
                    .saturating_add(y.saturating_sub(1).saturating_mul(365))
                    .saturating_add(y.div_euclid(4));
                (start, if y.rem_euclid(4) == 3 { 366 } else { 365 })
            }
            Self::Persian => {
                // Khayam's residues 1, 5, 9, 13, 17, 22, 26, 30 modulo 33
                // apply throughout the prescribed AP 1206..1498 interval.
                // We extrapolate the same cycle elsewhere. See Borkowski,
                // "The Persian calendar for 3000 years", Table II.
                let leaps = y.saturating_mul(8).saturating_add(21);
                let start = PERSIAN
                    .saturating_add(y.saturating_sub(1).saturating_mul(365))
                    .saturating_add(leaps.div_euclid(33));
                (start, if leaps.rem_euclid(33) >= 25 { 366 } else { 365 })
            }
            Self::Hebrew => {
                let start = tishrei(y);
                let end = tishrei(y.saturating_add(1));
                // Common years have 353..355 days and leap years have 383..385.
                (
                    start,
                    u32::try_from(end.saturating_sub(start)).unwrap_or_default(),
                )
            }
            Self::Lunar(calendar) => return Year::lunar(calendar, calendar.year(number)),
        };
        Year {
            number,
            start,
            days,
            rule: self,
            lunar: None,
        }
    }

    /// Locate a date without iterating from an origin. The mean duration of
    /// a year gives an estimate at most one year away from the actual year.
    pub fn at(self, date: Date) -> Year {
        let day = i64::from(date.epoch_days());
        let number = match self {
            Self::Gregorian(offset) => date.fields().year.saturating_sub(i32::from(offset)),
            Self::Indian => date.fields().year.saturating_sub(78),
            Self::Alexandrian(offset) => {
                estimate(day, COPTIC, 4, 1461).saturating_sub(i32::from(offset))
            }
            Self::Persian => estimate(day, PERSIAN, 33, 12_053),
            // The mean of 235 lunations per 19 years. Rounding to a
            // whole month and postponements shift New Year by < 32 days.
            Self::Hebrew => estimate(day, HEBREW, 98_496, 35_975_351),
            Self::Lunar(calendar) => return Year::lunar(calendar, calendar.at(date)),
        };
        let year = self.year(number);
        if day < year.start {
            self.year(number.saturating_sub(1))
        } else if day.saturating_sub(year.start) >= i64::from(year.days) {
            self.year(number.saturating_add(1))
        } else {
            year
        }
    }

    pub fn months_before_year(self, number: i32) -> i64 {
        let y = i64::from(number);
        match self {
            Self::Hebrew => lunations(y),
            Self::Lunar(calendar) => calendar.months_before_year(number),
            Self::Alexandrian(_) => y.saturating_mul(13),
            Self::Gregorian(_) | Self::Indian | Self::Persian => y.saturating_mul(12),
        }
    }
}

/// A year can begin outside the represented epoch-day interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Year {
    number: i32,
    start: i64,
    days: u32,
    rule: Rule,
    lunar: Option<jillclimb_lunar::Year>,
}

impl Year {
    const fn lunar(calendar: Lunar, year: jillclimb_lunar::Year) -> Self {
        Self {
            number: year.year,
            start: year.start,
            days: year.days(),
            rule: Rule::Lunar(calendar),
            lunar: Some(year),
        }
    }

    pub const fn number(self) -> i32 {
        self.number
    }
    pub const fn start(self) -> i64 {
        self.start
    }
    pub const fn days(self) -> u32 {
        self.days
    }

    pub const fn leap_month(self) -> Option<u32> {
        if let Some(lunar) = self.lunar {
            return lunar.leap_month;
        }
        if matches!(self.rule, Rule::Hebrew) && self.days > 355 {
            Some(6)
        } else {
            None
        }
    }

    pub const fn months(self) -> u32 {
        if matches!(self.rule, Rule::Alexandrian(_)) || self.leap_month().is_some() {
            13
        } else {
            12
        }
    }

    pub const fn in_leap_year(self) -> bool {
        match self.rule {
            Rule::Lunar(Lunar::UmAlQura | Lunar::IslamicCivil | Lunar::IslamicTbla) => {
                self.days > 354
            }
            Rule::Hebrew | Rule::Lunar(Lunar::Chinese | Lunar::Dangi) => {
                self.leap_month().is_some()
            }
            Rule::Gregorian(_) | Rule::Indian | Rule::Alexandrian(_) | Rule::Persian => {
                self.days == 366
            }
        }
    }

    pub fn length(self, month: u32) -> Option<u32> {
        if !(1..=self.months()).contains(&month) {
            return None;
        }
        Some(match self.rule {
            Rule::Gregorian(offset) => {
                return jillclimb_gregorian::days_in_month(
                    self.number
                        .rem_euclid(400)
                        .saturating_add(i32::from(offset)),
                    month,
                );
            }
            Rule::Alexandrian(_) => {
                if month == 13 {
                    self.days.checked_sub(360)?
                } else {
                    30
                }
            }
            Rule::Indian => match month {
                1 => self.days.checked_sub(335)?,
                2..=6 => 31,
                _ => 30,
            },
            Rule::Persian => match month {
                1..=6 => 31,
                12 => self.days.checked_sub(336)?,
                _ => 30,
            },
            Rule::Hebrew => match month {
                2 if self.days.rem_euclid(10) == 5 => 30, // Long Cheshvan.
                3 if self.days.rem_euclid(10) == 3 => 29, // Short Kislev.
                6 if self.in_leap_year() => 30,           // Adar I.
                _ => {
                    let common = month.checked_sub(u32::from(self.in_leap_year() && month > 6))?;
                    if common.is_multiple_of(2) { 29 } else { 30 }
                }
            },
            Rule::Lunar(_) => return self.lunar?.length(month),
        })
    }

    pub fn date(self, month: u32, day: u32) -> Option<Date> {
        if day == 0 || day > self.length(month)? {
            return None;
        }
        let mut days = self.start.checked_add(i64::from(day.checked_sub(1)?))?;
        for previous in 1..month {
            days = days.checked_add(i64::from(self.length(previous)?))?;
        }
        Some(Date::from_epoch_days(i32::try_from(days).ok()?))
    }
}

fn gregorian_year(year: i32, offset: i16) -> (i64, u32) {
    let cycle = i64::from(year.div_euclid(400)).saturating_mul(146_097);
    let reduced = year.rem_euclid(400).saturating_add(i32::from(offset));
    (
        jillclimb_gregorian::year_start(reduced).saturating_add(cycle),
        jillclimb_gregorian::days_in_year(reduced),
    )
}

fn estimate(day: i64, epoch: i64, years: i64, days: i64) -> i32 {
    // Every rule has strictly positive cycle length. For an i32 epoch
    // day the estimate is within seven million years of zero.
    let n = day
        .saturating_sub(epoch)
        .saturating_mul(years)
        .checked_div_euclid(days);
    n.and_then(|n| i32::try_from(n).ok())
        .unwrap_or_default()
        .saturating_add(1)
}

const fn lunations(year: i64) -> i64 {
    year.saturating_mul(235).saturating_sub(234).div_euclid(19)
}

const fn hebrew_leap(year: i64) -> bool {
    year.saturating_mul(7).saturating_add(1).rem_euclid(19) < 7
}

// One day is 24 × 1080 parts. The first molad (mean new moon) occurred
// Monday at 5h 204 parts. A lunation is 29 days, 12h and 793 parts.
// The product stays within ±2.1e16 for the entire i32 year domain.
const fn tishrei(year: i64) -> i64 {
    let parts = lunations(year).saturating_mul(765_433).saturating_add(5604);
    let mut day = parts.div_euclid(25_920);
    let time = parts.rem_euclid(25_920);
    // Noon or later, Tuesday in a common year from 9h 204 parts,
    // or Monday after a leap year from 15h 589 parts.
    if time >= 19_440
        || day.rem_euclid(7) == 1 && time >= 9924 && !hebrew_leap(year)
        || day.rem_euclid(7) == 0 && time >= 16_789 && hebrew_leap(year.saturating_sub(1))
    {
        day = day.saturating_add(1);
    }
    // Rosh Hashanah cannot fall on Wednesday, Friday or Sunday.
    if matches!(day.rem_euclid(7), 2 | 4 | 6) {
        day = day.saturating_add(1);
    }
    HEBREW.saturating_add(day)
}
