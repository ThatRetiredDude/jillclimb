//! English date and time patterns. Formatting and parts use the same text.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Write};
use core::ops::Range;

use date::{Components, Moment};
use date_calendar::Date;
use date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Month, Name, NumberingSystem, Options, Settings,
    Style, TimeZone, ZoneName,
};
use utf16::Writer;

// The year and era may instead be a related year and year name. A closing
// parenthesis can end a date or join the following literal. There are at
// most eleven fields and ten literals for a complete date/time pattern.
// Labels are checked in date_calendar's generator. Including astral
// digits and a signed i32 related year, fields take at most
// 9+17+4+21+15+4+4+4+6+16 units plus a zone label.
// Date separators, a connector and time separators take at most 8+5+5.
// An appended second replaces two colons and four units of minute digits
// with " (second: " and ")". This needs five more units. The missing
// minute also leaves room for a trailing literal among the 21 parts.
const MAX_PARTS: usize = 21;
const MAX_UNITS: usize = 123
    + if zone_label::WIDTH > 26 {
        zone_label::WIDTH
    } else {
        26
    };

#[derive(Clone, Copy)]
pub struct Pattern<'a> {
    units: &'a [u16],
    spans: &'a [Span],
    local: Components,
    era: Option<&'static str>,
}

impl<'a> Pattern<'a> {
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

    /// Part indices repeated for each endpoint in an English interval.
    /// The other parts are shared, including their connecting literals.
    pub fn varying(self, end: Self, options: Options) -> Range<usize> {
        let length = self.spans.len().max(end.spans.len());
        let mut range = 0..length;
        if self.spans.len() != end.spans.len() || self.era != end.era {
            return range;
        }
        let position = |field| self.spans.iter().position(|s| s.kind == field);
        let year = self.local.year == end.local.year;
        let month = year && self.local.month == end.local.month;
        let f = options.fields();
        let first_time = self.spans.iter().position(|s| {
            matches!(
                s.kind,
                Part::Hour | Part::Minute | Part::Second | Part::Period | Part::Fraction
            )
        });
        if let Some(first) = first_time {
            if !month || self.local.day != end.local.day {
                return range;
            }
            range.start = first;
            // LDML h, hm and hmv share a period and/or zone. Neither
            // a change of period nor a seasonal label may be elided.
            if f.hour.is_some() && f.second.is_none() && f.fraction.is_none() {
                for kind in [Part::Zone, Part::Period] {
                    if let Some(i) = position(kind)
                        && i.checked_add(1) == Some(range.end)
                        && self.parts().nth(i) == end.parts().nth(i)
                    {
                        range.end = i.saturating_sub(1);
                    }
                }
            }
        } else if f.zone_name.is_none() {
            let calendar = options.settings().calendar;
            if f.year.is_some()
                && calendar != Calendar::Iso
                && let Some(i) = position(Part::Era)
            {
                range.end = i.saturating_sub(1);
            }
            // The yMMMd and yMMMEd interval patterns share a year for
            // textual months. Lunar years can contain multiple parts.
            if year
                && matches!(f.month, Some(Month::Long | Month::Short | Month::Narrow))
                && !matches!(calendar, Calendar::Chinese | Calendar::Dangi)
            {
                if let Some(i) = position(Part::Year) {
                    if calendar == Calendar::Iso {
                        range.start = position(Part::Month).unwrap_or_default();
                    } else {
                        range.end = i.saturating_sub(1);
                    }
                }
                if month
                    && f.weekday.is_none()
                    && let Some(i) = position(Part::Day)
                {
                    if calendar == Calendar::Hebrew {
                        range.end = i.saturating_add(1);
                    } else {
                        range.start = i;
                    }
                }
            }
        }
        if range.is_empty() {
            return 0..length;
        }
        // A shared segment must reproduce both its part types and text.
        // Identical text alone cannot establish semantic equality.
        for (i, (a, b)) in self.parts().zip(end.parts()).enumerate() {
            if !range.contains(&i) && a != b {
                return 0..length;
            }
        }
        range
    }

    // Compare all larger units through the displayed precision. Two-digit years,
    // narrow month names and repeated weekdays can produce identical text.
    // ECMA-402 Table 6 omits timeZoneName, including in a repeated hour.
    pub fn same_fields(self, other: Self, options: Options) -> bool {
        if self.era != other.era {
            return false;
        }
        let a = self.local;
        let b = other.local;
        let f = options.fields();
        if day_period(a, f) != day_period(b, f) {
            return false;
        }
        let mut relevant = false;
        if let Some(fraction) = f.fraction {
            let truncate = |millis: u32| match fraction {
                Fraction::One => millis.div_euclid(100),
                Fraction::Two => millis.div_euclid(10),
                Fraction::Three => millis,
            };
            if truncate(a.millisecond) != truncate(b.millisecond) {
                return false;
            }
            relevant = true;
        }
        for (visible, equal) in [
            (f.second.is_some(), a.second == b.second),
            (f.minute.is_some(), a.minute == b.minute),
            (f.hour.is_some(), a.hour == b.hour),
            (f.day_period.is_some(), (a.hour < 12) == (b.hour < 12)),
            (f.day.is_some() || f.weekday.is_some(), a.day == b.day),
            (f.month.is_some(), a.month == b.month),
        ] {
            relevant |= visible;
            if relevant && !equal {
                return false;
            }
        }
        a.year == b.year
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

    pub fn render(
        &mut self,
        time: impl Into<Moment>,
        options: Options,
    ) -> Result<Pattern<'_>, fmt::Error> {
        self.len = 0;
        self.count = 0;
        let settings = options.settings();
        self.system = settings.numbering_system;
        let fields = options.fields();
        let (wall, instant) = match time.into() {
            Moment::Instant(time) => {
                let millis = time.as_millis();
                let offset = settings
                    .time_zone
                    .offset_seconds(millis)
                    .ok_or(fmt::Error)?;
                (time.local_at_seconds(offset), Some((millis, offset)))
            }
            Moment::Plain(wall) => (wall, None),
        };
        let parts = wall.components();
        let date = Date::new(settings.calendar, wall.date());
        self.date(&date, fields)?;
        self.time(parts, fields, settings)?;
        if let (Some(width), Some((millis, offset))) = (fields.zone_name, instant) {
            self.separator(" ")?;
            self.zone(settings.time_zone, width, millis, offset)?;
        }
        Ok(Pattern {
            units: self.units.get(..self.len).ok_or(fmt::Error)?,
            spans: self.spans.get(..self.count).ok_or(fmt::Error)?,
            // Compare untruncated years and ordinal months. Both era and
            // year matter when an era begins partway through a year.
            local: Components {
                year: date.fields().year,
                month: date.fields().month.checked_sub(1).ok_or(fmt::Error)?,
                day: date.fields().day,
                ..parts
            },
            era: date.fields().era,
        })
    }

    fn date(&mut self, date: &Date, f: Fields) -> fmt::Result {
        let iso = date.calendar() == Calendar::Iso;
        let day_first = date.calendar() == Calendar::Hebrew;
        let numeric = matches!(f.month, None | Some(Month::Two | Month::Numeric));
        let mut separator = ", ";
        if !iso && let Some(width) = f.weekday {
            let name = date.weekday(width).ok_or(fmt::Error)?;
            self.push(Part::Weekday, format_args!("{name}"))?;
        }
        if iso && let Some(width) = f.year {
            self.year(date, width, f.month)?;
            separator = if numeric { "-" } else { " " };
        }
        if day_first && let Some(width) = f.day {
            self.separator(separator)?;
            self.number(Part::Day, date.fields().day, width)?;
            separator = " ";
        }
        if let Some(month) = f.month {
            self.separator(separator)?;
            self.push(Part::Month, format_args!("{}", date.month(month)))?;
            separator = if !numeric {
                " "
            } else if iso {
                "-"
            } else {
                "/"
            };
        }
        if !day_first && let Some(width) = f.day {
            self.separator(separator)?;
            self.number(Part::Day, date.fields().day, width)?;
            separator = if numeric { "/" } else { ", " };
        }
        if !iso && let Some(width) = f.year {
            self.separator(separator)?;
            self.year(date, width, f.month)?;
        }
        if let Some(width) = f.era {
            let era = date.era(width).ok_or(fmt::Error)?;
            self.separator(" ")?;
            self.push(Part::Era, format_args!("{era}"))?;
        }
        if iso && let Some(width) = f.weekday {
            let name = date.weekday(width).ok_or(fmt::Error)?;
            self.separator(", ")?;
            self.push(Part::Weekday, format_args!("{name}"))?;
        }
        Ok(())
    }

    fn year(&mut self, date: &Date, width: Digits, month: Option<Month>) -> fmt::Result {
        let fields = date.fields();
        if matches!(date.calendar(), Calendar::Chinese | Calendar::Dangi) {
            self.push(Part::RelatedYear, format_args!("{}", fields.year))?;
            if matches!(month, None | Some(Month::Long)) {
                let name = date.year_name().ok_or(fmt::Error)?;
                self.separator("(")?;
                self.push(Part::YearName, format_args!("{name}"))?;
                self.separator(")")?;
            }
            return Ok(());
        }
        let year = fields.era_year.unwrap_or(fields.year);
        // FormatDateTimePattern converts year zero and negative years
        // to the positive count. This conversion excludes relatedYear.
        let number = if year <= 0 {
            year.unsigned_abs().checked_add(1).ok_or(fmt::Error)?
        } else {
            year.unsigned_abs()
        };
        self.number(Part::Year, number, width)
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
        let appended = f.hour.is_some() && f.minute.is_none() && f.second.is_some();
        if appended {
            // Without a minute, a colon would mislabel the second.
            self.period(c, f, settings.hour_cycle, connector)?;
            separator = " (second: ";
        }
        if let Some(width) = f.second {
            self.separator(separator)?;
            self.number(Part::Second, c.second, width)?;
            separator = self.system.decimal(".");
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
        if appended {
            return self.separator(")");
        }
        self.period(c, f, settings.hour_cycle, connector)
    }

    fn period(
        &mut self,
        c: Components,
        f: Fields,
        cycle: HourCycle,
        connector: &str,
    ) -> fmt::Result {
        if let Some(period) = day_period(c, f) {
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
        } else if f.hour.is_some() && cycle.is_twelve_hour() {
            self.separator(" ")?;
            let period = if c.hour < 12 { "AM" } else { "PM" };
            self.push(Part::Period, format_args!("{period}"))?;
        }
        Ok(())
    }

    fn zone(&mut self, zone: TimeZone, width: ZoneName, millis: i64, offset: i32) -> fmt::Result {
        if zone.is_utc() {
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
        if let Some(label) = zone_label::label(zone, millis, width) {
            return self.push(Part::Zone, format_args!("{label}"));
        }
        // The GMT fallback preserves historical sub-minute offsets.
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
        if matches!(kind, Part::Literal)
            && let Some(last) = self
                .spans
                .get_mut(..self.count)
                .ok_or(fmt::Error)?
                .last_mut()
            && matches!(last.kind, Part::Literal)
        {
            last.end = end;
            return Ok(());
        }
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

#[derive(Clone, Copy, Eq, PartialEq)]
enum Part {
    Literal,
    Weekday,
    Month,
    Day,
    Year,
    YearName,
    RelatedYear,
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
            Self::YearName => "yearName",
            Self::RelatedYear => "relatedYear",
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

/// English flexible periods use the visible minute and second to distinguish
/// noon. Use the same label for single dates and for range comparisons.
fn day_period(c: Components, f: Fields) -> Option<&'static str> {
    let width = f.day_period?;
    let at_hour = (f.minute.is_none() || c.minute == 0) && (f.second.is_none() || c.second == 0);
    Some(match c.hour {
        0..=11 => "in the morning",
        12 if at_hour && width == Name::Narrow => "n",
        12 if at_hour => "noon",
        12..=17 => "in the afternoon",
        18..=20 => "in the evening",
        _ => "at night",
    })
}
