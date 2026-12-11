//! Localized date and time patterns. Formatting and parts use the same text.

#![no_std]

use core::fmt::{self, Write};
use core::ops::Range;

use jillclimb_date::{Components, Moment};
use jillclimb_date_calendar::{Date, Names};
use jillclimb_date_layout::{Layout, Piece};
use jillclimb_date_style::{
    Calendar, Digits, Fields, Fraction, HourCycle, Language, Month, NumberingSystem, Options,
    Settings, Style, ZoneName,
};
use jillclimb_utf16::Writer;

// The year and era may instead be a related year and year name. A closing
// parenthesis can end a date or join the following literal. There are at
// most eleven fields and ten literals for a complete date/time pattern.
// Labels are checked in date_calendar's generator. Including astral
// digits and a signed i32 related year, fields take at most
// 10+21+4+21+23+4+4+4+6+16 units plus a zone label.
// Date punctuation, a connector, and time punctuation take up to
// 8+10+7 units. Appending a second uses up to 16 units for the hour
// suffix, label and parentheses. With no minute or style, the two
// colons, four minute units and three connector units are spare.
// Zone names have a generated bound. UTC and offsets need at most 27.
const MAX_PARTS: usize = 21;
const MAX_UNITS: usize = 145
    + if jillclimb_zone_label::WIDTH > 27 {
        jillclimb_zone_label::WIDTH
    } else {
        27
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
        // TODO(anp) add locale-specific interval elision patterns. A
        // full pair of endpoints preserves every field in other orders.
        if options.settings().language != Language::English
            || self.spans.len() != end.spans.len()
            || self.era != end.era
        {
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
        let language = options.settings().language;
        if day_period(a, f, language) != day_period(b, f, language) {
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
        let date = Date::new(
            Names::get(settings.language),
            settings.calendar,
            wall.date(),
        );
        self.date(&date, fields, settings)?;
        let zone = fields.zone_name.zip(instant);
        let zone_first = settings.language == Language::Chinese;
        if zone_first && let Some((width, (millis, offset))) = zone {
            self.separator(" ")?;
            self.zone(settings, width, millis, offset)?;
        }
        self.time(parts, fields, settings)?;
        if !zone_first && let Some((width, (millis, offset))) = zone {
            self.separator(" ")?;
            self.zone(settings, width, millis, offset)?;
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

    fn date(&mut self, date: &Date, f: Fields, settings: Settings) -> fmt::Result {
        Layout::new(settings, f).visit(|piece| match piece {
            Piece::Literal(text) => self.separator(text),
            Piece::Day(width) => self.number(Part::Day, date.fields().day, width),
            Piece::Month(width) => self.push(Part::Month, format_args!("{}", date.month(width))),
            Piece::Year(width) => self.year(date, width, f.month, settings.language),
            Piece::Weekday(width) => {
                let name = date.weekday(width).ok_or(fmt::Error)?;
                self.push(Part::Weekday, format_args!("{name}"))
            }
            Piece::Era(width) => {
                let era = date.era(width).ok_or(fmt::Error)?;
                self.push(Part::Era, format_args!("{era}"))
            }
        })
    }

    fn year(
        &mut self,
        date: &Date,
        width: Digits,
        month: Option<Month>,
        language: Language,
    ) -> fmt::Result {
        let fields = date.fields();
        if matches!(date.calendar(), Calendar::Chinese | Calendar::Dangi) {
            self.push(Part::RelatedYear, format_args!("{}", fields.year))?;
            if matches!(month, None | Some(Month::Long)) {
                let name = date.year_name().ok_or(fmt::Error)?;
                if !language.year_first() {
                    self.separator("(")?;
                }
                self.push(Part::YearName, format_args!("{name}"))?;
                if !language.year_first() {
                    self.separator(")")?;
                }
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
        let language = settings.language;
        let connector = jillclimb_date_layout::connector(settings);
        let clock_units =
            language == Language::Japanese && settings.time_style == Some(Style::Full);
        let mut separator = connector;
        let period = day_period(c, f, language).or_else(|| {
            if f.hour.is_some() && settings.hour_cycle.is_twelve_hour() {
                Some(Names::get(language).half(c.hour))
            } else {
                None
            }
        });
        let early_period = language.year_first() && f.hour.is_some();
        if early_period && let Some(label) = period {
            self.separator(connector)?;
            self.push(Part::Period, format_args!("{label}"))?;
            separator = if language == Language::Korean {
                " "
            } else {
                ""
            };
        }
        let appended = f.hour.is_some() && f.minute.is_none() && f.second.is_some();
        if let Some(width) = f.hour {
            let hour = match settings.hour_cycle {
                HourCycle::H12 if c.hour.rem_euclid(12) == 0 => 12,
                HourCycle::H11 | HourCycle::H12 => c.hour.rem_euclid(12),
                HourCycle::H24 if c.hour == 0 => 24,
                HourCycle::H23 | HourCycle::H24 => c.hour,
            };
            self.separator(separator)?;
            self.number(Part::Hour, hour, width)?;
            if f.minute.is_none() && (appended || f.fraction.is_none()) {
                self.separator(jillclimb_date_layout::hour_unit(settings, f))?;
            }
            separator = if clock_units { "時" } else { ":" };
        }
        if let Some(width) = f.minute {
            self.separator(separator)?;
            self.number(Part::Minute, c.minute, width)?;
            separator = if clock_units { "分" } else { ":" };
        }
        if appended {
            // Without a minute, a colon would mislabel the second.
            if !early_period && let Some(label) = period {
                self.separator(" ")?;
                self.push(Part::Period, format_args!("{label}"))?;
            }
            separator = jillclimb_date_layout::second_label(language);
        }
        if let Some(width) = f.second {
            self.separator(separator)?;
            self.number(Part::Second, c.second, width)?;
            separator = jillclimb_date_layout::decimal(settings);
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
        if clock_units && f.second.is_some() {
            self.separator("秒")?;
        }
        if !early_period && let Some(label) = period {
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
            self.push(Part::Period, format_args!("{label}"))?;
        }
        if language == Language::Hindi
            && matches!(settings.date_style, Some(Style::Full | Style::Long))
            && settings.time_style.is_some()
        {
            self.separator(" बजे")?;
        }
        Ok(())
    }

    fn zone(
        &mut self,
        settings: Settings,
        width: ZoneName,
        millis: i64,
        offset: i32,
    ) -> fmt::Result {
        let names = Names::get(settings.language);
        let zone = settings.time_zone;
        let gmt = names.gmt();
        let explicit = matches!(width, ZoneName::ShortOffset | ZoneName::LongOffset);
        if zone.is_utc() && !explicit {
            let label = match width {
                ZoneName::Long => names.utc(),
                ZoneName::Short => "UTC",
                ZoneName::ShortOffset
                | ZoneName::LongOffset
                | ZoneName::ShortGeneric
                | ZoneName::LongGeneric => gmt,
            };
            return self.push(Part::Zone, format_args!("{label}"));
        }
        if let Some(label) = jillclimb_zone_label::label(settings.language, zone, millis, width) {
            return self.push(Part::Zone, format_args!("{label}"));
        }
        // The GMT fallback preserves historical sub-minute offsets.
        if offset == 0 && !explicit {
            return self.push(Part::Zone, format_args!("{gmt}"));
        }
        let short = matches!(
            width,
            ZoneName::Short | ZoneName::ShortOffset | ZoneName::ShortGeneric
        );
        // Among installed locales French overrides LDML's hourFormat
        // negative sign. The timeZone identifier itself always uses ASCII.
        let sign = if offset >= 0 {
            "+"
        } else if settings.language == Language::French {
            "−"
        } else {
            "-"
        };
        let total = offset.unsigned_abs();
        let hours = total.div_euclid(3600);
        let minutes = total.div_euclid(60).rem_euclid(60);
        let seconds = total.rem_euclid(60);
        let padding = if short { 1 } else { 2 };
        if seconds != 0 {
            self.push(
                Part::Zone,
                format_args!("{gmt}{sign}{hours:0padding$}:{minutes:02}:{seconds:02}"),
            )
        } else if short && minutes == 0 {
            self.push(Part::Zone, format_args!("{gmt}{sign}{hours}"))
        } else {
            self.push(
                Part::Zone,
                format_args!("{gmt}{sign}{hours:0padding$}:{minutes:02}"),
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
        if self.count > 0 && !text.is_empty() {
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

/// Flexible periods use the visible minute and second for exact-hour rules.
fn day_period(c: Components, f: Fields, language: Language) -> Option<&'static str> {
    let width = f.day_period?;
    let at_hour = (f.minute.is_none() || c.minute == 0) && (f.second.is_none() || c.second == 0);
    Some(Names::get(language).period(c.hour, at_hour, width))
}
