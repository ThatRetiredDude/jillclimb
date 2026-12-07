//! Deterministic ISO string formatting for Temporal.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Write};

use jillclimb_temporal::{
    Calendar, Date, DateTime, Instant, NS_PER_MINUTE, NS_PER_SECOND, Slots, Temporal, Time, Zone,
    round_offset,
};
use jillclimb_utf16::Writer;

/// Expanded year, nanosecond precision and both critical annotations.
/// Allow 32 ASCII code units for zone identifiers and 16 for calendar names.
pub const MAX_UNITS: usize =
    "-271821-04-20T00:00:00.000000000+00:00[!America/Argentina/ComodRivadavia][!u-ca=islamic-umalqura]".len();

/// Formatting of already rounded values. `instant_zone` affects only
/// `Instant`. `offset` and `time_zone` affect only `ZonedDateTime`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    pub precision: Precision,
    pub calendar: Display,
    pub time_zone: Display,
    pub offset: bool,
    pub instant_zone: Option<Zone>,
}

impl Options {
    fn date_time(self, out: &mut Writer<'_>, dt: DateTime) -> Option<()> {
        DateForm::Full.write(out, dt.date).ok()?;
        write!(out, "T{}", Clock::new(dt.time, self.precision)?).ok()
    }

    fn local(self, out: &mut Writer<'_>, instant: Instant, zone: Zone, offset: bool) -> Option<()> {
        self.date_time(out, zone.local(instant)?)?;
        if offset {
            // Historical offsets can contain seconds. Only the displayed
            // offset rounds to minutes, never the local wall time.
            let ns = round_offset(zone.offset_at(instant));
            let minutes = i16::try_from(ns.div_euclid(NS_PER_MINUTE)).ok()?;
            write!(out, "{}", Offset::minutes(minutes)).ok()?;
        }
        Some(())
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            precision: Precision::Auto,
            calendar: Display::Auto,
            time_zone: Display::Auto,
            offset: true,
            instant_zone: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Precision {
    #[default]
    Auto,
    Minute,
    Digits(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Display {
    #[default]
    Auto,
    Never,
    Always,
    Critical,
}

impl Display {
    fn annotation(self, automatic: bool) -> Option<&'static str> {
        match self {
            Self::Auto => automatic.then_some(""),
            Self::Never => None,
            Self::Always => Some(""),
            Self::Critical => Some("!"),
        }
    }
}

/// The original named or fixed-offset time zone identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZoneId(pub Zone);

impl fmt::Display for ZoneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(name) = self.0.name() {
            return f.write_str(name);
        }
        // A Zone without a name always has a minute offset.
        Offset::minutes(self.0.minutes().ok_or(fmt::Error)?).fmt(f)
    }
}

/// An exact UTC offset. Include seconds only when required.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offset {
    negative: bool,
    clock: Clock,
}

impl Offset {
    pub fn new(nanoseconds: i64) -> Option<Self> {
        let time = Time::from_nanoseconds(nanoseconds.checked_abs()?)?;
        let precision = if nanoseconds.rem_euclid(NS_PER_MINUTE) == 0 {
            Precision::Minute
        } else {
            Precision::Auto
        };
        Some(Self {
            negative: nanoseconds < 0,
            clock: Clock::new(time, precision)?,
        })
    }

    fn minutes(minutes: i16) -> Self {
        let value = u32::from(minutes.unsigned_abs());
        Self {
            negative: minutes < 0,
            clock: Clock {
                hour: value.div_euclid(60),
                minute: value.rem_euclid(60),
                seconds: None,
            },
        }
    }
}

impl fmt::Display for Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.negative { "-" } else { "+" })?;
        self.clock.fmt(f)
    }
}

/// The optional decimal point and digits of a fractional second.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fraction {
    value: u32,
    width: u8,
}

impl Fraction {
    /// Take the first `precision` of nine digits, or trim trailing zeros
    /// when precision is absent. The caller rounds the time before formatting.
    pub fn new(nanos: u32, precision: Option<u8>) -> Option<Self> {
        if nanos >= 1_000_000_000 || precision.is_some_and(|digits| digits > 9) {
            return None;
        }
        let mut value = nanos;
        let mut width = 9_u8;
        while width > 0 {
            let keep = match precision {
                Some(digits) => width == digits,
                None => !value.is_multiple_of(10),
            };
            if keep {
                break;
            }
            value = value.div_euclid(10);
            width = width.checked_sub(1)?;
        }
        Some(Self { value, width })
    }
}

impl fmt::Display for Fraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.width == 0 {
            return Ok(());
        }
        write!(
            f,
            ".{:0width$}",
            self.value,
            width = usize::from(self.width)
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Clock {
    hour: u32,
    minute: u32,
    seconds: Option<(u32, Fraction)>,
}

impl Clock {
    fn new(time: Time, precision: Precision) -> Option<Self> {
        let [hour, minute, second, ..] = time.fields();
        let nanos = u32::try_from(time.nanoseconds().rem_euclid(NS_PER_SECOND)).ok()?;
        let seconds = match precision {
            Precision::Minute => None,
            Precision::Auto => Some((second, Fraction::new(nanos, None)?)),
            Precision::Digits(digits) => Some((second, Fraction::new(nanos, Some(digits))?)),
        };
        Some(Self {
            hour,
            minute,
            seconds,
        })
    }
}

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)?;
        if let Some((second, fraction)) = self.seconds {
            write!(f, ":{second:02}{fraction}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DateForm {
    Full,
    MonthDay,
    YearMonth,
}

impl DateForm {
    fn write(self, out: &mut Writer<'_>, date: Date) -> fmt::Result {
        let fields = date.fields();
        if self != Self::MonthDay {
            let year = fields.year;
            if (0..=9999).contains(&year) {
                write!(out, "{year:04}-")?;
            } else {
                write!(out, "{year:+07}-")?;
            }
        }
        write!(out, "{:02}", fields.month)?;
        if self != Self::YearMonth {
            write!(out, "-{:02}", fields.day)?;
        }
        Ok(())
    }
}

/// Write a Temporal ISO string to fixed scratch space. Rounding and its
/// option conversions precede this operation. An invalid date or precision
/// fails before any output. Only publish the returned slice.
pub fn format(slots: Slots, options: Options, scratch: &mut [u16; MAX_UNITS]) -> Option<&[u16]> {
    Temporal::new(slots)?;
    if matches!(options.precision, Precision::Digits(10..)) {
        return None;
    }
    let mut out = Writer::new(scratch);
    let short = slots.calendar() == Some(Calendar::Iso)
        && matches!(options.calendar, Display::Auto | Display::Never);
    match slots {
        Slots::PlainYearMonth(date, _) if short => {
            DateForm::YearMonth.write(&mut out, date).ok()?
        }
        Slots::PlainMonthDay(date, _) if short => DateForm::MonthDay.write(&mut out, date).ok()?,
        Slots::PlainDate(date, _)
        | Slots::PlainYearMonth(date, _)
        | Slots::PlainMonthDay(date, _) => {
            DateForm::Full.write(&mut out, date).ok()?;
        }
        Slots::PlainTime(time) => write!(out, "{}", Clock::new(time, options.precision)?).ok()?,
        Slots::PlainDateTime(dt, _) => options.date_time(&mut out, dt)?,
        Slots::Instant(instant) => {
            if let Some(zone) = options.instant_zone {
                options.local(&mut out, instant, zone, true)?;
            } else {
                options.date_time(&mut out, instant.utc())?;
                out.write_char('Z').ok()?;
            }
        }
        Slots::ZonedDateTime(instant, zone, _) => {
            options.local(&mut out, instant, zone, options.offset)?;
            if let Some(flag) = options.time_zone.annotation(true) {
                write!(out, "[{flag}{}]", ZoneId(zone)).ok()?;
            }
        }
    }
    if let Some(calendar) = slots.calendar()
        && let Some(flag) = options.calendar.annotation(calendar != Calendar::Iso)
    {
        write!(out, "[{flag}u-ca={}]", calendar.name()).ok()?;
    }
    let count = MAX_UNITS.checked_sub(out.remaining())?;
    scratch.get(..count)
}
