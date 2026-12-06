//! ECMAScript Date strings with UTC as the system time zone.

#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::fmt::{self, Display, Write};
use core::slice::IterMut;

use date::{Components, Time};

/// The longest local form has a negative six-digit year and no time zone name.
pub const MAX_UNITS: usize = "Tue Apr 20 -271821 00:00:00 GMT+0000".len();

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// String-producing Date methods that do not require locale data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Local,
    Utc,
    Iso,
    Date,
    Time,
}

impl Format {
    /// Write to fixed scratch space. Only the returned prefix is part of the result.
    pub fn write(
        self,
        time: Option<Time>,
        scratch: &mut [u16; MAX_UNITS],
    ) -> Result<&[u16], FormatError> {
        let mut out = Output(scratch.iter_mut());
        match time {
            Some(time) => self.render(time, &mut out),
            None if self == Self::Iso => return Err(FormatError::InvalidTime),
            None => out.write_str("Invalid Date"),
        }
        .map_err(|_| FormatError::InvalidRepresentation)?;
        let written = MAX_UNITS
            .checked_sub(out.0.len())
            .ok_or(FormatError::InvalidRepresentation)?;
        scratch
            .get(..written)
            .ok_or(FormatError::InvalidRepresentation)
    }

    fn render(self, time: Time, out: &mut Output<'_>) -> fmt::Result {
        let Components {
            year,
            month,
            day,
            weekday,
            hour,
            minute,
            second,
            millisecond,
        } = time.components();
        if self == Self::Iso {
            if (0..=9999).contains(&year) {
                write!(out, "{year:04}")?;
            } else {
                write!(out, "{year:+07}")?;
            }
            let month = month.checked_add(1).ok_or(fmt::Error)?;
            return write!(
                out,
                "-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z"
            );
        }
        if self != Self::Time {
            let weekday = WEEKDAYS
                .get(usize::try_from(weekday).map_err(|_| fmt::Error)?)
                .ok_or(fmt::Error)?;
            let month = MONTHS
                .get(usize::try_from(month).map_err(|_| fmt::Error)?)
                .ok_or(fmt::Error)?;
            let sign = if year < 0 { "-" } else { "" };
            let year = year.unsigned_abs();
            if self == Self::Utc {
                write!(out, "{weekday}, {day:02} {month} {sign}{year:04}")?;
            } else {
                write!(out, "{weekday} {month} {day:02} {sign}{year:04}")?;
            }
            if self == Self::Date {
                return Ok(());
            }
            out.write_str(" ")?;
        }
        let offset = if self == Self::Utc { "" } else { "+0000" };
        write!(out, "{hour:02}:{minute:02}:{second:02} GMT{offset}")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatError {
    /// Formatting an invalid date as ISO raises a guest `RangeError`.
    InvalidTime,
    /// An internal representation invariant failed.
    InvalidRepresentation,
}

impl Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTime => "invalid time value",
            Self::InvalidRepresentation => "invalid date representation",
        })
    }
}

impl Error for FormatError {}

struct Output<'a>(IterMut<'a, u16>);

impl Write for Output<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for unit in text.encode_utf16() {
            *self.0.next().ok_or(fmt::Error)? = unit;
        }
        Ok(())
    }
}

struct Input<'a>(&'a [u16]);

impl Input<'_> {
    /// ECMA-262 Date Time String Format, including reduced forms and expanded years.
    fn iso(mut self) -> Option<Time> {
        let negative = self.consume("-");
        let expanded = negative || self.consume("+");
        let year = self.year(if expanded { 6 } else { 4 }, negative)?;
        let mut month = 1;
        let mut day = 1;
        if self.consume("-") {
            month = self.two(12)?;
            if self.consume("-") {
                day = self.two(31)?;
            }
        }
        if month == 0 || day == 0 {
            return None;
        }

        let (mut hour, mut minute, mut second, mut millisecond) = (0, 0, 0, 0);
        let mut offset = 0.0;
        if self.consume("T") {
            (hour, minute) = self.clock(24)?;
            if self.consume(":") {
                second = self.two(59)?;
                if self.consume(".") {
                    millisecond = self.number(3)?;
                }
            }
            if hour == 24 && (minute != 0 || second != 0 || millisecond != 0) {
                return None;
            }
            if !self.0.is_empty() && !self.consume("Z") {
                let positive = self.consume("+");
                if !positive && !self.consume("-") {
                    return None;
                }
                let (hours, minutes) = self.clock(23)?;
                offset = f64::from(hours) * 60.0 + f64::from(minutes);
                if !positive {
                    offset = -offset;
                }
            }
        }
        if !self.0.is_empty() {
            return None;
        }
        // A zone offset can bring an otherwise out-of-range local time back
        // into range. Apply the offset before TimeClip in Time::make.
        Time::make(
            year,
            f64::from(month) - 1.0,
            f64::from(day),
            f64::from(hour),
            f64::from(minute) - offset,
            f64::from(second),
            f64::from(millisecond),
        )
    }

    /// The exact `toUTCString` and `toString` forms produced by this implementation.
    fn named(mut self) -> Option<Time> {
        let weekday = self.name(&WEEKDAYS)?;
        let utc = self.consume(",");
        self.require(" ")?;
        let (month, day) = if utc {
            let day = self.two(31)?;
            self.require(" ")?;
            (self.name(&MONTHS)?, day)
        } else {
            let month = self.name(&MONTHS)?;
            self.require(" ")?;
            (month, self.two(31)?)
        };
        self.require(" ")?;
        let negative = self.consume("-");
        let width = self.0.iter().position(|&u| u == u16::from(b' '))?;
        if !(4..=6).contains(&width) || (width > 4 && self.0.first()? == &u16::from(b'0')) {
            return None;
        }
        let year = self.year(width, negative)?;
        self.require(" ")?;
        let (hour, minute) = self.clock(23)?;
        self.require(":")?;
        let second = self.two(59)?;
        self.require(if utc { " GMT" } else { " GMT+0000" })?;
        if !self.0.is_empty() {
            return None;
        }
        let time = Time::make(
            year,
            f64::from(month),
            f64::from(day),
            f64::from(hour),
            f64::from(minute),
            f64::from(second),
            0.0,
        )?;
        let parts = time.components();
        (parts.weekday == weekday && parts.day == day).then_some(time)
    }

    fn consume(&mut self, ascii: &str) -> bool {
        let Some((prefix, rest)) = self.0.split_at_checked(ascii.len()) else {
            return false;
        };
        if !prefix.iter().copied().eq(ascii.bytes().map(u16::from)) {
            return false;
        }
        self.0 = rest;
        true
    }

    fn require(&mut self, ascii: &str) -> Option<()> {
        self.consume(ascii).then_some(())
    }

    fn name(&mut self, names: &[&str]) -> Option<u32> {
        u32::try_from(names.iter().position(|name| self.consume(name))?).ok()
    }

    fn number(&mut self, width: usize) -> Option<u32> {
        let (digits, rest) = self.0.split_at_checked(width)?;
        let mut value = 0_u32;
        for &unit in digits {
            let digit = unit.checked_sub(u16::from(b'0'))?;
            if digit > 9 {
                return None;
            }
            value = value.checked_mul(10)?.checked_add(u32::from(digit))?;
        }
        self.0 = rest;
        Some(value)
    }

    fn year(&mut self, width: usize, negative: bool) -> Option<f64> {
        let year = self.number(width)?;
        if negative && year == 0 {
            return None;
        }
        Some(if negative {
            -f64::from(year)
        } else {
            f64::from(year)
        })
    }

    fn two(&mut self, max: u32) -> Option<u32> {
        let value = self.number(2)?;
        (value <= max).then_some(value)
    }

    fn clock(&mut self, max_hour: u32) -> Option<(u32, u32)> {
        let hour = self.two(max_hour)?;
        self.require(":")?;
        Some((hour, self.two(59)?))
    }
}

/// Interpret a `Date.parse` argument after `ToString`. Unrecognized strings yield an invalid date.
pub fn parse(units: &[u16]) -> Option<Time> {
    // The longest ISO form, including an offset, is shorter than the longest local form.
    if units.len() > MAX_UNITS {
        return None;
    }
    let input = Input(units);
    match u8::try_from(*units.first()?).ok()? {
        b'+' | b'-' | b'0'..=b'9' => input.iso(),
        _ => input.named(),
    }
}
