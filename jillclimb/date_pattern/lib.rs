//! English date and time patterns. Formatting and parts use the same text.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Write};

use date::{Components, Time};
use date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Month, Name, NumberingSystem, Options, Settings,
    Style, TimeZone, ZoneName,
};
use utf16::Writer;

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
// Eleven fields and at most ten intervening literals. Even astral digits
// fit in 9 + 9 + 4 + 12 + 13 + 4 + 4 + 4 + 6 + 16 + 26 field units.
// The connector takes at most four units, four date literals two each
// and five time literals one each. The total is at most 124 units.
const MAX_PARTS: usize = 21;
const MAX_UNITS: usize = 128;

#[derive(Clone, Copy)]
pub struct Pattern<'a> {
    units: &'a [u16],
    spans: &'a [Span],
    local: Components,
}

impl<'a> Pattern<'a> {
    /// Range comparison uses the same local fields as rendering.
    pub const fn local(self) -> Components {
        self.local
    }

    pub const fn units(self) -> &'a [u16] {
        self.units
    }

    pub fn parts(
        self,
    ) -> impl ExactSizeIterator<Item = Result<(&'static str, &'a [u16]), fmt::Error>> {
        self.spans.iter().map(move |span| {
            let text = self
                .units
                .get(usize::from(span.start)..usize::from(span.end))
                .ok_or(fmt::Error)?;
            Ok((span.kind.name(), text))
        })
    }
}

/// Scratch space bounded by the supported field names and literals. Output
/// becomes visible only when all fields have been written.
pub struct Buffer {
    system: NumberingSystem,
    units: [u16; MAX_UNITS],
    spans: [Span; MAX_PARTS],
    len: usize,
    count: usize,
}

impl Buffer {
    pub const fn new() -> Self {
        Self {
            units: [0; MAX_UNITS],
            system: NumberingSystem::Latn,
            spans: [Span {
                kind: Part::Literal,
                start: 0,
                end: 0,
            }; MAX_PARTS],
            len: 0,
            count: 0,
        }
    }

    pub fn render(&mut self, time: Time, options: Options) -> Result<Pattern<'_>, fmt::Error> {
        self.len = 0;
        self.count = 0;
        let settings = options.settings();
        self.system = settings.numbering_system;
        let fields = options.fields();
        let offset = settings
            .time_zone
            .offset_seconds(time.as_millis())
            .ok_or(fmt::Error)?;
        let parts = time.components_at_seconds(offset);
        self.date(parts, fields, settings.calendar)?;
        self.time(parts, fields, settings)?;
        if let Some(width) = fields.zone_name {
            self.separator(" ")?;
            self.zone(settings.time_zone, width, offset)?;
        }
        Ok(Pattern {
            units: self.units.get(..self.len).ok_or(fmt::Error)?,
            spans: self.spans.get(..self.count).ok_or(fmt::Error)?,
            local: parts,
        })
    }

    fn date(&mut self, c: Components, f: Fields, calendar: Calendar) -> fmt::Result {
        if let Some(width) = f.weekday {
            self.name(Part::Weekday, &DAYS, c.weekday, width)?;
        }
        let numeric = matches!(f.month, None | Some(Month::Numeric | Month::Two));
        let year = if c.year <= 0 {
            c.year.unsigned_abs().checked_add(1).ok_or(fmt::Error)?
        } else {
            c.year.unsigned_abs()
        };
        let mut separator = ", ";
        if calendar == Calendar::Iso
            && let Some(width) = f.year
        {
            self.separator(separator)?;
            self.number(Part::Year, year, width)?;
            separator = if numeric { "-" } else { " " };
        }
        if let Some(month) = f.month {
            self.separator(separator)?;
            match month {
                Month::Numeric | Month::Two => self.number(
                    Part::Month,
                    c.month.checked_add(1).ok_or(fmt::Error)?,
                    if month == Month::Two {
                        Digits::Two
                    } else {
                        Digits::Numeric
                    },
                )?,
                Month::Long => self.name(Part::Month, &MONTHS, c.month, Name::Long)?,
                Month::Short => self.name(Part::Month, &MONTHS, c.month, Name::Short)?,
                Month::Narrow => self.name(Part::Month, &MONTHS, c.month, Name::Narrow)?,
            }
            separator = if !numeric {
                " "
            } else if calendar == Calendar::Iso {
                "-"
            } else {
                "/"
            };
        }
        if let Some(width) = f.day {
            self.separator(separator)?;
            self.number(Part::Day, c.day, width)?;
            separator = if numeric { "/" } else { ", " };
        }
        if calendar == Calendar::Gregorian
            && let Some(width) = f.year
        {
            self.separator(separator)?;
            self.number(Part::Year, year, width)?;
        }
        if let Some(width) = f.era {
            let era = match (width, c.year <= 0) {
                (Name::Short, true) => "BC",
                (Name::Short, false) => "AD",
                (Name::Long, true) => "Before Christ",
                (Name::Long, false) => "Anno Domini",
                (Name::Narrow, true) => "B",
                (Name::Narrow, false) => "A",
            };
            self.separator(" ")?;
            self.push(Part::Era, format_args!("{era}"))?;
        }
        Ok(())
    }

    fn time(&mut self, c: Components, f: Fields, settings: Settings) -> fmt::Result {
        let connector = if matches!(settings.date_style, Some(Style::Full | Style::Long)) {
            " at "
        } else {
            ", "
        };
        let mut separator = connector;
        if let Some(width) = f.hour {
            let hour = match settings.hour_cycle {
                HourCycle::H12 if c.hour.rem_euclid(12) == 0 => 12,
                HourCycle::H11 | HourCycle::H12 => c.hour.rem_euclid(12),
                HourCycle::H24 if c.hour == 0 => 24,
                HourCycle::H23 | HourCycle::H24 => c.hour,
            };
            self.separator(separator)?;
            self.number(Part::Hour, hour, width)?;
            separator = ":";
        }
        if let Some(width) = f.minute {
            self.separator(separator)?;
            self.number(Part::Minute, c.minute, width)?;
            separator = ":";
        }
        if let Some(width) = f.second {
            self.separator(separator)?;
            self.number(Part::Second, c.second, width)?;
            separator = ".";
        }
        if let Some(fraction) = f.fraction {
            self.separator(separator)?;
            match fraction {
                Fraction::One => self.push(
                    Part::Fraction,
                    format_args!("{}", c.millisecond.div_euclid(100)),
                )?,
                Fraction::Two => self.push(
                    Part::Fraction,
                    format_args!("{:02}", c.millisecond.div_euclid(10)),
                )?,
                Fraction::Three => {
                    self.push(Part::Fraction, format_args!("{:03}", c.millisecond))?
                }
            }
        }
        if let Some(width) = f.day_period {
            let period = day_period(c, width);
            self.separator(
                if f.hour.is_none()
                    && f.minute.is_none()
                    && f.second.is_none()
                    && f.fraction.is_none()
                {
                    connector
                } else {
                    " "
                },
            )?;
            self.push(Part::Period, format_args!("{period}"))?;
        } else if f.hour.is_some() && settings.hour_cycle.is_twelve_hour() {
            self.separator(" ")?;
            let period = if c.hour < 12 { "AM" } else { "PM" };
            self.push(Part::Period, format_args!("{period}"))?;
        }
        Ok(())
    }

    fn zone(&mut self, zone: TimeZone, width: ZoneName, offset: i32) -> fmt::Result {
        if zone == TimeZone::UTC {
            let label = match width {
                ZoneName::Long => "Coordinated Universal Time",
                ZoneName::Short => "UTC",
                ZoneName::ShortOffset
                | ZoneName::LongOffset
                | ZoneName::ShortGeneric
                | ZoneName::LongGeneric => "GMT",
            };
            return self.push(Part::Zone, format_args!("{label}"));
        }
        // TODO(anp) Use localized specific and generic names when
        // metazone data is available. The GMT fallback preserves seconds.
        if offset == 0 {
            return self.push(Part::Zone, format_args!("GMT"));
        }
        let short = matches!(
            width,
            ZoneName::Short | ZoneName::ShortOffset | ZoneName::ShortGeneric
        );
        let sign = if offset < 0 { "-" } else { "+" };
        let total = offset.unsigned_abs();
        let hours = total.div_euclid(3600);
        let minutes = total.div_euclid(60).rem_euclid(60);
        let seconds = total.rem_euclid(60);
        let padding = if short { 1 } else { 2 };
        if seconds != 0 {
            self.push(
                Part::Zone,
                format_args!("GMT{sign}{hours:0padding$}:{minutes:02}:{seconds:02}"),
            )
        } else if short && minutes == 0 {
            self.push(Part::Zone, format_args!("GMT{sign}{hours}"))
        } else {
            self.push(
                Part::Zone,
                format_args!("GMT{sign}{hours:0padding$}:{minutes:02}"),
            )
        }
    }

    fn name(&mut self, kind: Part, table: &[&str], index: u32, width: Name) -> fmt::Result {
        let text = *table
            .get(usize::try_from(index).map_err(|_| fmt::Error)?)
            .ok_or(fmt::Error)?;
        let text = match width {
            Name::Narrow => text.get(..1).ok_or(fmt::Error)?,
            Name::Short => text.get(..3).ok_or(fmt::Error)?,
            Name::Long => text,
        };
        self.push(kind, format_args!("{text}"))
    }

    fn number(&mut self, kind: Part, number: u32, width: Digits) -> fmt::Result {
        match width {
            Digits::Numeric => self.push(kind, format_args!("{number}")),
            Digits::Two => self.push(kind, format_args!("{:02}", number.rem_euclid(100))),
        }
    }

    fn separator(&mut self, text: &str) -> fmt::Result {
        if self.count > 0 {
            self.push(Part::Literal, format_args!("{text}"))?;
        }
        Ok(())
    }

    fn push(&mut self, kind: Part, args: fmt::Arguments<'_>) -> fmt::Result {
        let start = u8::try_from(self.len).map_err(|_| fmt::Error)?;
        let mut output = Writer::new(self.units.get_mut(self.len..).ok_or(fmt::Error)?);
        if self.system == NumberingSystem::Latn {
            output.write_fmt(args)?;
        } else {
            Localized {
                system: self.system,
                writer: &mut output,
            }
            .write_fmt(args)?;
        }
        self.len = MAX_UNITS
            .checked_sub(output.remaining())
            .ok_or(fmt::Error)?;
        let end = u8::try_from(self.len).map_err(|_| fmt::Error)?;
        *self.spans.get_mut(self.count).ok_or(fmt::Error)? = Span { kind, start, end };
        self.count = self.count.checked_add(1).ok_or(fmt::Error)?;
        Ok(())
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

// Rendering always supplies the decimal digits as ASCII. Write each
// selected digit as one scalar so part boundaries never split a pair.
struct Localized<'a, 'b> {
    system: NumberingSystem,
    writer: &'a mut Writer<'b>,
}

impl Write for Localized<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for c in text.chars() {
            let scalar = if let Some(value) = c.to_digit(10) {
                let value = u8::try_from(value).map_err(|_| fmt::Error)?;
                self.system.digit(value).ok_or(fmt::Error)?
            } else {
                c
            };
            self.writer.write_char(scalar)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Span {
    kind: Part,
    start: u8,
    end: u8,
}

#[derive(Clone, Copy)]
enum Part {
    Literal,
    Weekday,
    Month,
    Day,
    Year,
    Era,
    Hour,
    Minute,
    Second,
    Fraction,
    Period,
    Zone,
}

impl Part {
    const fn name(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::Weekday => "weekday",
            Self::Month => "month",
            Self::Day => "day",
            Self::Year => "year",
            Self::Era => "era",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::Fraction => "fractionalSecond",
            Self::Period => "dayPeriod",
            Self::Zone => "timeZoneName",
        }
    }
}

/// The same localized day period is used for rendering and range collapse.
pub fn day_period(c: Components, width: Name) -> &'static str {
    match c.hour {
        6..=11 => "in the morning",
        12 if c.minute == 0 && c.second == 0 && c.millisecond == 0 => {
            if width == Name::Narrow {
                "n"
            } else {
                "noon"
            }
        }
        12..=17 => "in the afternoon",
        18..=20 => "in the evening",
        _ => "at night",
    }
}
