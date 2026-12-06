//! English labels for the shared proleptic calendars.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Display, Formatter};

use calendar::{Calendar, Fields};
use date_style::{Month, Name};

static TABLES: Tables = include!("tables.in");

/// One local day. Projection uses the same rules as Temporal, including
/// era boundaries and the distinction between month ordinals and codes.
pub struct Date {
    calendar: Calendar,
    fields: Fields,
}

impl Date {
    pub fn new(calendar: Calendar, year: i32, month: u32, day: u32) -> Option<Self> {
        let iso = gregorian::Date::new(year, month, day)?;
        Some(Self {
            calendar,
            fields: calendar.fields(iso),
        })
    }

    pub const fn calendar(&self) -> Calendar {
        self.calendar
    }

    pub const fn fields(&self) -> &Fields {
        &self.fields
    }

    pub fn weekday(&self, width: Name) -> Option<&'static str> {
        let day = usize::try_from(self.fields.day_of_week.rem_euclid(7)).ok()?;
        Some(TABLES.days.get(day)?.name(width))
    }

    pub fn era(&self, width: Name) -> Option<&'static str> {
        let era = if self.calendar == Calendar::Iso {
            if self.fields.year <= 0 { "bce" } else { "ce" }
        } else {
            self.fields.era?
        };
        let group = match (self.calendar, era) {
            (_, "ce" | "bce") => "gregorian",
            (Calendar::Ethioaa, _) => "ethiopic",
            (Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::UmAlQura, _) => "islamic",
            (calendar, _) => calendar.name(),
        };
        let (_, _, names) = TABLES
            .eras
            .iter()
            .find(|&&(c, e, _)| c == group && e == era)?;
        Some(names.name(width))
    }

    /// 1984 began a 60-year cycle. Before the epoch the index still
    /// advances continuously across year zero.
    pub fn year_name(&self) -> Option<&'static str> {
        if !matches!(self.calendar, Calendar::Chinese | Calendar::Dangi) {
            return None;
        }
        let index = self.fields.year.checked_sub(1984)?.rem_euclid(60);
        TABLES.cycle.get(usize::try_from(index).ok()?).copied()
    }

    pub fn month(&self, width: Month) -> impl Display + '_ {
        MonthLabel { date: self, width }
    }

    fn labels(&self) -> Option<&'static Labels> {
        let code = self.fields.month_code;
        let mut number = code.number();
        let table = match self.calendar {
            Calendar::Iso
            | Calendar::Gregory
            | Calendar::Buddhist
            | Calendar::Japanese
            | Calendar::Roc => TABLES.gregorian,
            Calendar::Chinese | Calendar::Dangi => TABLES.chinese,
            Calendar::Coptic => TABLES.coptic,
            Calendar::Ethiopic | Calendar::Ethioaa => TABLES.ethiopic,
            Calendar::Hebrew => {
                // LDML reserves index 6 for Adar I even in common years.
                if number == 6 && self.fields.in_leap_year {
                    return Some(&TABLES.adar_two);
                }
                if number >= 6 || code.leap() {
                    number = number.checked_add(1)?;
                }
                TABLES.hebrew
            }
            Calendar::Indian => TABLES.indian,
            Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::UmAlQura => TABLES.islamic,
            Calendar::Persian => TABLES.persian,
        };
        table.get(usize::try_from(number.checked_sub(1)?).ok()?)
    }
}

struct MonthLabel<'a> {
    date: &'a Date,
    width: Month,
}

impl Display for MonthLabel<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let code = self.date.fields.month_code;
        let number = code.number();
        match self.width {
            Month::Numeric => write!(f, "{number}")?,
            Month::Two => write!(f, "{number:02}")?,
            Month::Long => f.write_str(self.date.labels().ok_or(fmt::Error)?.long)?,
            Month::Short => f.write_str(self.date.labels().ok_or(fmt::Error)?.short)?,
            Month::Narrow => f.write_str(self.date.labels().ok_or(fmt::Error)?.narrow)?,
        }
        if code.leap() && matches!(self.date.calendar, Calendar::Chinese | Calendar::Dangi) {
            let suffix = match self.width {
                Month::Numeric | Month::Two => TABLES.numeric_leap,
                Month::Narrow => TABLES.narrow_leap,
                Month::Short | Month::Long => TABLES.leap,
            };
            f.write_str(suffix)?;
        }
        Ok(())
    }
}

struct Labels {
    long: &'static str,
    short: &'static str,
    narrow: &'static str,
}

impl Labels {
    const fn name(&self, width: Name) -> &'static str {
        match width {
            Name::Long => self.long,
            Name::Short => self.short,
            Name::Narrow => self.narrow,
        }
    }
}

struct Tables {
    days: &'static [Labels],
    gregorian: &'static [Labels],
    chinese: &'static [Labels],
    coptic: &'static [Labels],
    ethiopic: &'static [Labels],
    hebrew: &'static [Labels],
    adar_two: Labels,
    indian: &'static [Labels],
    islamic: &'static [Labels],
    persian: &'static [Labels],
    eras: &'static [(&'static str, &'static str, Labels)],
    cycle: &'static [&'static str],
    leap: &'static str,
    narrow_leap: &'static str,
    numeric_leap: &'static str,
}
