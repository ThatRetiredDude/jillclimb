//! Pinned CLDR labels for the shared proleptic calendars.

#![no_std]

use core::fmt::{self, Display, Formatter};

use jillclimb_calendar::{Calendar, Fields};
use jillclimb_date_style::{Language, Month, Name};

include!("tables.in");

/// One local day. Projection uses the same rules as Temporal, including
/// era boundaries and the distinction between month ordinals and codes.
pub struct Date {
    names: &'static Names,
    calendar: Calendar,
    fields: Fields,
}

impl Date {
    pub fn new(names: &'static Names, calendar: Calendar, iso: jillclimb_gregorian::Date) -> Self {
        Self {
            names,
            calendar,
            fields: calendar.fields(iso),
        }
    }

    pub const fn calendar(&self) -> Calendar {
        self.calendar
    }

    pub const fn fields(&self) -> &Fields {
        &self.fields
    }

    pub fn weekday(&self, width: Name) -> Option<&'static str> {
        let day = usize::try_from(self.fields.day_of_week.rem_euclid(7)).ok()?;
        Some(self.names.days.get(day)?.name(width))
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
        let (_, _, names) = self
            .names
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
        self.names.cycle.get(usize::try_from(index).ok()?).copied()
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
            | Calendar::Roc => self.names.gregorian,
            Calendar::Chinese | Calendar::Dangi => self.names.chinese,
            Calendar::Coptic => self.names.coptic,
            Calendar::Ethiopic | Calendar::Ethioaa => self.names.ethiopic,
            Calendar::Hebrew => {
                // LDML reserves index 6 for Adar I even in common years.
                if number == 6 && self.fields.in_leap_year {
                    return Some(&self.names.adar_two);
                }
                if number >= 6 || code.leap() {
                    number = number.checked_add(1)?;
                }
                self.names.hebrew
            }
            Calendar::Indian => self.names.indian,
            Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::UmAlQura => {
                self.names.islamic
            }
            Calendar::Persian => self.names.persian,
        };
        table.get(usize::try_from(number.checked_sub(1)?).ok()?)
    }
}

/// Localized labels for both date and clock fields.
pub struct Names {
    utc: &'static str,
    gmt: &'static str,
    am: &'static str,
    pm: &'static str,
    periods: &'static [(u32, u32, Labels)],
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
    leap: (&'static str, &'static str),
    narrow_leap: (&'static str, &'static str),
    numeric_leap: (&'static str, &'static str),
}

impl Names {
    pub const fn get(language: Language) -> &'static Self {
        match language {
            Language::English => &EN,
            Language::German => &DE,
            Language::AustrianGerman => &DE_AT,
            Language::French => &FR,
            Language::Japanese => &JA,
            Language::Hindi => &HI,
            Language::Italian => &IT,
            Language::Korean => &KO,
            Language::Chinese => &ZH,
            Language::Arabic | Language::EgyptianArabic => &AR,
        }
    }

    pub const fn utc(&self) -> &'static str {
        self.utc
    }

    pub const fn gmt(&self) -> &'static str {
        self.gmt
    }

    pub const fn half(&self, hour: u32) -> &'static str {
        if hour < 12 { self.am } else { self.pm }
    }

    /// Exact-hour rules precede intervals. An interval can cross midnight.
    pub fn period(&self, hour: u32, exact: bool, width: Name) -> &'static str {
        for &(start, end, ref names) in self.periods {
            let matched = match start.cmp(&end) {
                core::cmp::Ordering::Equal => exact && hour == start,
                core::cmp::Ordering::Less => (start..end).contains(&hour),
                core::cmp::Ordering::Greater => hour >= start || hour < end,
            };
            if matched {
                return names.name(width);
            }
        }
        self.half(hour)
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
        let (before, after) =
            if code.leap() && matches!(self.date.calendar, Calendar::Chinese | Calendar::Dangi) {
                let names = self.date.names;
                match self.width {
                    Month::Numeric | Month::Two => names.numeric_leap,
                    Month::Narrow => names.narrow_leap,
                    Month::Short | Month::Long => names.leap,
                }
            } else {
                ("", "")
            };
        f.write_str(before)?;
        match self.width {
            Month::Numeric => write!(f, "{number}")?,
            Month::Two => write!(f, "{number:02}")?,
            Month::Long => f.write_str(self.date.labels().ok_or(fmt::Error)?.long)?,
            Month::Short => f.write_str(self.date.labels().ok_or(fmt::Error)?.short)?,
            Month::Narrow => f.write_str(self.date.labels().ok_or(fmt::Error)?.narrow)?,
        }
        f.write_str(after)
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
