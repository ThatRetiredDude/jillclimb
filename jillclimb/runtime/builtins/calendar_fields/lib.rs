//! Resolve already converted Temporal calendar fields. The caller performs
//! observable property reads and coercions before invoking this module.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Display, Formatter};

use jillclimb_temporal::{Calendar, Date, MonthCode, Overflow, Slots, Temporal};

/// The date part of a prepared property bag. An ISO month-day year only
/// determines leap status. Larger ISO month-day years can be reduced modulo
/// 400 before conversion to i32. Large positive month/day values may saturate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CalendarFields<'a> {
    pub era: Option<&'a [u16]>,
    pub era_year: Option<i32>,
    pub year: Option<i32>,
    pub month_code: Option<MonthCode>,
    pub month: Option<u32>,
    pub day: Option<u32>,
}

impl CalendarFields<'_> {
    /// A base supplies exactly the fields of `ISODateToFields` for `with`.
    /// The caller checks for a nonempty partial bag, counting time fields too.
    pub fn resolve(
        mut self,
        calendar: Calendar,
        kind: Kind,
        overflow: Overflow,
        base: Option<Date>,
    ) -> Result<Date, Error> {
        if !calendar.supports_era() {
            self.era = None;
            self.era_year = None;
        }
        if let Some(base) = base {
            self.merge(calendar, kind, base);
        }
        if kind == Kind::YearMonth {
            self.day = Some(1);
        }
        // Missing required fields precede validation of the era spelling
        // and calendar membership of a syntactically valid month code.
        let day = self.day.ok_or(Error::Type)?;
        if self.month.is_none() && self.month_code.is_none() {
            return Err(Error::Type);
        }
        let year = match (self.era, self.era_year) {
            (Some(era), Some(era_year)) => {
                let y = calendar.year(era, era_year).ok_or(Error::Range)?;
                if self.year.is_some_and(|year| year != y) {
                    return Err(Error::Range);
                }
                Some(y)
            }
            (None, None) => self.year,
            _ => return Err(Error::Type),
        };
        let year = match year {
            Some(y) => y,
            None if kind != Kind::MonthDay => return Err(Error::Type),
            None if calendar == Calendar::Iso => 1972,
            None if self.month.is_some() => return Err(Error::Type),
            None => {
                let code = self.month_code.ok_or(Error::Type)?;
                return calendar.month_day(code, day, overflow).ok_or(Error::Range);
            }
        };
        let month = if let Some(code) = self.month_code {
            let month = calendar
                .ordinal_month(year, code, overflow)
                .ok_or(Error::Range)?;
            if self.month.is_some_and(|n| n != month) {
                return Err(Error::Range);
            }
            month
        } else {
            let month = self.month.ok_or(Error::Type)?;
            overflow
                .limit(month, calendar.months_in_year(year))
                .ok_or(Error::Range)?
        };
        let length = calendar.days_in_month(year, month).ok_or(Error::Range)?;
        let day = overflow.limit(day, length).ok_or(Error::Range)?;
        if kind == Kind::MonthDay {
            if calendar == Calendar::Iso {
                return Date::new(1972, month, day).ok_or(Error::Range);
            }
            // The year must overlap the Temporal range, even though the
            // requested day itself may lie outside it at either endpoint.
            if !year_in_range(calendar, year) {
                return Err(Error::Range);
            }
            let code = calendar.month_code(year, month).ok_or(Error::Range)?;
            return calendar.month_day(code, day, overflow).ok_or(Error::Range);
        }
        let date = calendar.date(year, month, day).ok_or(Error::Range)?;
        let slot = if kind == Kind::YearMonth {
            Slots::PlainYearMonth(date, calendar)
        } else {
            Slots::PlainDate(date, calendar)
        };
        Temporal::new(slot).ok_or(Error::Range)?;
        Ok(date)
    }

    fn merge(&mut self, calendar: Calendar, kind: Kind, base: Date) {
        let base = calendar.fields(base);
        // ISODateToFields never supplies an ordinal month or an era. Any
        // supplied year or era field replaces the receiver's year.
        if kind != Kind::MonthDay
            && self.year.is_none()
            && self.era.is_none()
            && self.era_year.is_none()
        {
            self.year = Some(base.year);
        }
        if self.month.is_none() && self.month_code.is_none() {
            self.month_code = Some(base.month_code);
        }
        if kind != Kind::YearMonth && self.day.is_none() {
            self.day = Some(base.day);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Date,
    YearMonth,
    MonthDay,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Type,
    Range,
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Type => "incomplete calendar fields",
            Self::Range => "invalid calendar fields",
        })
    }
}

impl core::error::Error for Error {}

fn year_in_range(calendar: Calendar, year: i32) -> bool {
    let in_range = |date| Temporal::new(Slots::PlainDate(date, calendar)).is_some();
    if calendar.date(year, 1, 1).is_some_and(in_range) {
        return true;
    }
    let month = calendar.months_in_year(year);
    let Some(day) = calendar.days_in_month(year, month) else {
        return false;
    };
    calendar.date(year, month, day).is_some_and(in_range)
}
