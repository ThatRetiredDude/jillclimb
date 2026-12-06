//! Validated options for English `Intl.DateTimeFormat` records.

#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::fmt::{self, Display, Formatter};

use time_zone::Zone;
use zone_rules::Rules;

pub use calendar::Calendar;
pub use numbering_system::System as NumberingSystem;

// Use one spelling table for GetOption and resolvedOptions.
macro_rules! choices {
    ($name:ident { $($variant:ident: $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn parse(value: &[u16]) -> Option<Self> {
                $(if value.iter().copied().eq($text.encode_utf16()) {
                    return Some(Self::$variant);
                })+
                None
            }

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }
    };
}

pub const CALENDAR_UNITS: usize = Calendar::UmAlQura.name().len();

/// Immutable resolved options. No guest references or implicit time-zone state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options(Settings);

impl Options {
    pub fn resolve(mut settings: Settings, mode: Mode) -> Result<Self, StyleConflict> {
        if settings.date_style.is_some() || settings.time_style.is_some() {
            if settings.fields != Fields::default()
                || (mode == Mode::Date && settings.time_style.is_some())
                || (mode == Mode::Time && settings.date_style.is_some())
            {
                return Err(StyleConflict);
            }
        } else {
            let fields = &mut settings.fields;
            // Neither era nor timeZoneName suppresses default components.
            let has_date = fields.weekday.is_some()
                || fields.year.is_some()
                || fields.month.is_some()
                || fields.day.is_some();
            let has_time = fields.hour.is_some()
                || fields.minute.is_some()
                || fields.second.is_some()
                || fields.day_period.is_some()
                || fields.fraction.is_some();
            let need_defaults = match mode {
                Mode::Date => !has_date,
                Mode::Time => !has_time,
                Mode::Both | Mode::Constructor => !has_date && !has_time,
            };
            if need_defaults {
                if mode != Mode::Time {
                    fields.year = Some(Digits::Numeric);
                    fields.month = Some(Month::Numeric);
                    fields.day = Some(Digits::Numeric);
                }
                if matches!(mode, Mode::Time | Mode::Both) {
                    fields.hour = Some(Digits::Numeric);
                    fields.minute = Some(Digits::Numeric);
                    fields.second = Some(Digits::Numeric);
                }
            }
            fields.match_widths(settings.hour_cycle, settings.calendar);
        }
        Ok(Self(settings))
    }

    /// Data exposed by `resolvedOptions`. Styles never expose component options.
    pub const fn settings(self) -> Settings {
        self.0
    }

    /// Components of the selected rendering pattern, including style expansion.
    pub fn fields(self) -> Fields {
        let mut fields = self.0.fields;
        if let Some(style) = self.0.date_style {
            fields.day = Some(Digits::Numeric);
            fields.year = Some(
                if style == Style::Short && self.0.calendar == Calendar::Gregory {
                    Digits::Two
                } else {
                    Digits::Numeric
                },
            );
            fields.month = Some(match style {
                Style::Full | Style::Long => Month::Long,
                Style::Medium => Month::Short,
                Style::Short => Month::Numeric,
            });
            if style == Style::Full {
                fields.weekday = Some(Name::Long);
            }
        }
        if let Some(style) = self.0.time_style {
            fields.hour = Some(Digits::Numeric);
            fields.minute = Some(Digits::Two);
            if style != Style::Short {
                fields.second = Some(Digits::Two);
            }
            fields.zone_name = match style {
                Style::Full => Some(ZoneName::Long),
                Style::Long => Some(ZoneName::Short),
                Style::Medium | Style::Short => None,
            };
        }
        fields.match_widths(self.0.hour_cycle, self.0.calendar);
        fields
    }
}

/// Constructor defaults to a date. `Date.prototype` methods can request a date,
/// a time, or both. Only their style options are restricted by this selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Constructor,
    Date,
    Time,
    Both,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    pub calendar: Calendar,
    pub numbering_system: NumberingSystem,
    pub hour_cycle: HourCycle,
    pub time_zone: TimeZone,
    pub date_style: Option<Style>,
    pub time_style: Option<Style>,
    pub fields: Fields,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            calendar: Calendar::Gregory,
            numbering_system: NumberingSystem::Latn,
            hour_cycle: HourCycle::H12,
            time_zone: TimeZone::UTC,
            date_style: None,
            time_style: None,
            fields: Fields::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Fields {
    pub weekday: Option<Name>,
    pub era: Option<Name>,
    pub year: Option<Digits>,
    pub month: Option<Month>,
    pub day: Option<Digits>,
    pub day_period: Option<Name>,
    pub hour: Option<Digits>,
    pub minute: Option<Digits>,
    pub second: Option<Digits>,
    pub fraction: Option<Fraction>,
    pub zone_name: Option<ZoneName>,
}

impl Fields {
    fn match_widths(&mut self, cycle: HourCycle, calendar: Calendar) {
        if self.hour.is_some() && !cycle.is_twelve_hour() {
            self.hour = Some(Digits::Two);
        }
        if self.minute.is_some() && self.hour.is_some() {
            self.minute = Some(Digits::Two);
        }
        if self.second.is_some() && (self.minute.is_some() || self.hour.is_some()) {
            self.second = Some(Digits::Two);
        }
        match calendar {
            Calendar::Gregory => {}
            Calendar::Iso => {
                if self.year.is_some() {
                    if self.month == Some(Month::Numeric) {
                        self.month = Some(Month::Two);
                    }
                    if self.day.is_some() && matches!(self.month, None | Some(Month::Two)) {
                        self.day = Some(Digits::Two);
                    }
                }
            }
            Calendar::Chinese | Calendar::Dangi => {
                // Related years are always untruncated. There is no era.
                self.era = None;
                if self.year.is_some() {
                    self.year = Some(Digits::Numeric);
                }
            }
            Calendar::Hebrew => {
                // Use the calendar's month names to distinguish leap Adar.
                if matches!(self.month, Some(Month::Numeric | Month::Two)) {
                    self.month = Some(Month::Short);
                }
            }
            Calendar::Buddhist
            | Calendar::Coptic
            | Calendar::Ethioaa
            | Calendar::Ethiopic
            | Calendar::Indian
            | Calendar::IslamicCivil
            | Calendar::IslamicTbla
            | Calendar::UmAlQura
            | Calendar::Japanese
            | Calendar::Persian
            | Calendar::Roc => {
                if self.year.is_some() && self.era.is_none() {
                    let numeric = matches!(self.month, Some(Month::Numeric | Month::Two));
                    self.era = Some(if calendar == Calendar::Japanese && numeric {
                        Name::Narrow
                    } else {
                        Name::Short
                    });
                }
            }
        }
    }
}

choices!(HourCycle {
    H11: "h11",
    H12: "h12",
    H23: "h23",
    H24: "h24"
});
choices!(Style {
    Full: "full",
    Long: "long",
    Medium: "medium",
    Short: "short"
});
choices!(Digits {
    Numeric: "numeric",
    Two: "2-digit"
});
choices!(Name {
    Long: "long",
    Short: "short",
    Narrow: "narrow"
});
choices!(Month {
    Numeric: "numeric",
    Two: "2-digit",
    Long: "long",
    Short: "short",
    Narrow: "narrow"
});
choices!(ZoneName {
    Short: "short",
    Long: "long",
    ShortOffset: "shortOffset",
    LongOffset: "longOffset",
    ShortGeneric: "shortGeneric",
    LongGeneric: "longGeneric",
});

impl HourCycle {
    pub const fn is_twelve_hour(self) -> bool {
        matches!(self, Self::H11 | Self::H12)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fraction {
    One,
    Two,
    Three,
}

impl Fraction {
    /// Range checking precedes flooring in `GetNumberOption`.
    pub fn from_number(value: f64) -> Option<Self> {
        if !(1.0..=3.0).contains(&value) {
            None
        } else if value < 2.0 {
            Some(Self::One)
        } else if value < 3.0 {
            Some(Self::Two)
        } else {
            Some(Self::Three)
        }
    }

    pub const fn digits(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
        }
    }
}

/// A primary IANA identifier or an explicit offset. A numeric zero
/// retains its own identifier even though it has the same offset as UTC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeZone {
    Named(Primary),
    Offset(Offset),
}

impl TimeZone {
    pub const UTC: Self = Self::Named(Primary(Zone::UTC.token()));
    pub const WIDTH: usize = Zone::WIDTH;
    pub const VERSION: u32 = Zone::VERSION;

    /// Links resolve to primary identifiers for Intl.DateTimeFormat.
    pub fn parse(input: &[u16]) -> Option<Self> {
        if let Some(offset) = Self::parse_offset(input) {
            return Some(Self::Offset(offset));
        }
        let zone = Zone::parse(input)?.primary();
        Some(Self::Named(Primary(zone.token())))
    }

    /// Require the exact revision and a canonical identifier on restore.
    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        let zone = Zone::from_token(version, token)?;
        (zone == zone.primary()).then_some(Self::Named(Primary(token)))
    }

    pub const fn from_minutes(minutes: i16) -> Option<Self> {
        if minutes.unsigned_abs() < 1440 {
            Some(Self::Offset(Offset(minutes)))
        } else {
            None
        }
    }

    /// Parses `±HH`, `±HHmm` and `±HH:mm` (no seconds or fractional minutes).
    pub fn parse_offset(input: &[u16]) -> Option<Offset> {
        let (&sign, input) = input.split_first()?;
        let sign = match u8::try_from(sign).ok()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let ([a, b], input) = input.split_first_chunk::<2>()?;
        let hours = pair(*a, *b)?;
        let minutes = match input {
            [] => 0,
            [a, b] | [0x3a, a, b] => pair(*a, *b)?,
            _ => return None,
        };
        if hours > 23 || minutes > 59 {
            return None;
        }
        let minutes = hours
            .checked_mul(60)?
            .checked_add(minutes)?
            .checked_mul(sign)?;
        Some(Offset(minutes))
    }

    /// Historical offsets can contain seconds. Query the pinned rules
    /// for each instant using the same version as the name table.
    pub fn offset_seconds(self, millis: i64) -> Option<i32> {
        match self {
            Self::Offset(offset) => i32::from(offset.0).checked_mul(60),
            Self::Named(primary) => {
                let zone = Zone::from_token(Self::VERSION, primary.0)?;
                let ns = i128::from(millis).checked_mul(1_000_000)?;
                Some(Rules::new(zone).offset_seconds(ns))
            }
        }
    }
}

impl Display for TimeZone {
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        let minutes = match *self {
            Self::Named(primary) => {
                let zone = Zone::from_token(Self::VERSION, primary.0).ok_or(fmt::Error)?;
                return out.write_str(zone.name());
            }
            Self::Offset(offset) => offset.0,
        };
        let sign = if minutes < 0 { '-' } else { '+' };
        let minutes = minutes.unsigned_abs();
        write!(
            out,
            "{sign}{:02}:{:02}",
            minutes.div_euclid(60),
            minutes.rem_euclid(60)
        )
    }
}

/// Only a verified primary can be stored in a formatter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Primary(u16);

impl Primary {
    pub const fn token(self) -> u16 {
        self.0
    }
}

/// A minute offset with magnitude less than one day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offset(i16);

impl Offset {
    pub const fn offset_minutes(self) -> i16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StyleConflict;

impl Display for StyleConflict {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("date and time styles conflict with requested components")
    }
}

impl Error for StyleConflict {}

fn pair(first: u16, second: u16) -> Option<i16> {
    let first = u8::try_from(first).ok()?.checked_sub(b'0')?;
    let second = u8::try_from(second).ok()?.checked_sub(b'0')?;
    if first > 9 || second > 9 {
        return None;
    }
    Some(i16::from(first.checked_mul(10)?.checked_add(second)?))
}
