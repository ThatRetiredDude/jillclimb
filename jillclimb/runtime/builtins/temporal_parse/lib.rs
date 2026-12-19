//! Temporal's ISO 8601 and RFC 9557 date and time grammar over UTF-16.
//! Parsing checks syntax. Callers resolve calendars, zones and instant bounds.

#![no_std]

use jillclimb_civil_time::{MinuteOffset, NS_PER_MINUTE, OffsetMatch, Time, UtcOffset};
use jillclimb_gregorian::Date;

const ISO: &[u16] = &[105, 115, 111, 56, 54, 48, 49]; // iso8601
const UTC: &[u16] = &[85, 84, 67];

/// String productions selected by the Temporal operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Goal {
    DateTime,
    Zoned,
    Instant,
    Time,
    MonthDay,
    YearMonth,
    RelativeTo,
}

/// Parsed fields. An omitted month-day year uses Temporal's reference year 1972.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parsed<'a> {
    pub date: Date,
    /// Nanoseconds since midnight. None denotes the start of the day.
    pub time: Option<Time>,
    pub offset: Offset,
    pub zone: Option<&'a [u16]>,
    pub calendar: Option<&'a [u16]>,
}

/// An explicit seconds field requires exact matching, even for zero seconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Offset {
    Absent,
    Z,
    Numeric(OffsetMatch),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Shape {
    Date,
    Time,
    MonthDay,
    YearMonth,
}

struct Head<'a> {
    shape: Shape,
    parsed: Parsed<'a>,
    implicit_zone: Option<&'a [u16]>,
    suffix: Input<'a>,
}

impl<'a> Head<'a> {
    fn read(units: &'a [u16]) -> Option<Self> {
        let mut input = Input(units);
        // An unprefixed clock that is also a valid month-day or year-month
        // is an early error as a time. Prefer those two forms before trying
        // the clock. An explicit T prevents the ambiguity.
        let (shape, date, has_time) = if let Some((shape, date)) = input.date() {
            let has_time = shape == Shape::Date && (input.eat(b' ') || input.time_designator());
            (shape, date, has_time)
        } else if let Some(date) = input.month_day() {
            (Shape::MonthDay, date, false)
        } else {
            input.time_designator();
            (Shape::Time, Date::new(0, 1, 1)?, true)
        };
        let mut offset = Offset::Absent;
        let mut implicit_zone = None;
        let time = if has_time {
            let (time, _) = input.clock(true)?;
            if input.eat(b'Z') || input.eat(b'z') {
                if shape == Shape::Time {
                    return None;
                }
                offset = Offset::Z;
                implicit_zone = Some(UTC);
            } else if !input.at_suffix() {
                let before = input;
                let numeric = input.offset()?;
                offset = Offset::Numeric(numeric);
                if matches!(numeric, OffsetMatch::Minutes(_)) {
                    implicit_zone = Some(input.consumed(before)?);
                }
            }
            Some(Time::from_nanoseconds(time)?)
        } else {
            None
        };
        input.at_suffix().then_some(Self {
            shape,
            parsed: Parsed {
                date,
                time,
                offset,
                zone: None,
                calendar: None,
            },
            implicit_zone,
            suffix: input,
        })
    }

    fn matches(&self, goal: Goal) -> bool {
        let date = self.shape == Shape::Date;
        let z = self.parsed.offset == Offset::Z;
        match goal {
            Goal::DateTime => date && !z,
            Goal::Zoned => date && self.parsed.zone.is_some(),
            Goal::Instant => date && self.parsed.offset != Offset::Absent,
            Goal::Time => self.parsed.time.is_some() && !z,
            Goal::MonthDay => (date || self.shape == Shape::MonthDay) && !z,
            Goal::YearMonth => (date || self.shape == Shape::YearMonth) && !z,
            Goal::RelativeTo => date && (!z || self.parsed.zone.is_some()),
        }
    }

    fn finish<E>(
        mut self,
        goal: Option<Goal>,
        check: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<Parsed<'a>>, E> {
        let input = &mut self.suffix;
        let mut first = true;
        let mut critical_calendar = false;
        while input.eat(b'[') {
            check(0)?;
            let critical = input.eat(b'!');
            let before = *input;
            if let Some(key) = input.token(Token::Key, check)?
                && input.eat(b'=')
            {
                let Some(value) = input.token(Token::Value, check)? else {
                    return Ok(None);
                };
                if key.iter().copied().eq("u-ca".encode_utf16()) {
                    if self.parsed.calendar.is_none() {
                        critical_calendar = critical;
                        self.parsed.calendar = Some(value);
                    } else if critical || critical_calendar {
                        return Ok(None);
                    }
                } else if critical {
                    return Ok(None);
                }
            } else if first {
                *input = before;
                let Some(zone) = input.zone(check)? else {
                    return Ok(None);
                };
                self.parsed.zone = Some(zone);
            } else {
                return Ok(None);
            }
            if !input.eat(b']') {
                return Ok(None);
            }
            first = false;
        }
        if !input.0.is_empty() || goal.is_some_and(|g| !self.matches(g)) {
            return Ok(None);
        }
        if matches!(self.shape, Shape::MonthDay | Shape::YearMonth)
            && let Some(calendar) = self.parsed.calendar
            && !calendar
                .iter()
                .map(|&c| u8::try_from(c).unwrap_or(0).to_ascii_lowercase())
                .eq("iso8601".bytes())
        {
            return Ok(None);
        }
        Ok(Some(self.parsed))
    }
}

#[derive(Clone, Copy)]
struct Input<'a>(&'a [u16]);

impl<'a> Input<'a> {
    fn peek(self) -> Option<u8> {
        u8::try_from(*self.0.first()?).ok()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if let Some((&unit, rest)) = self.0.split_first()
            && unit == u16::from(byte)
        {
            self.0 = rest;
            return true;
        }
        false
    }

    fn consumed(self, before: Self) -> Option<&'a [u16]> {
        before.0.get(..before.0.len().checked_sub(self.0.len())?)
    }

    fn at_suffix(self) -> bool {
        self.0.is_empty() || self.peek() == Some(b'[')
    }

    fn time_designator(&mut self) -> bool {
        self.eat(b'T') || self.eat(b't')
    }

    fn digits(&mut self, width: usize) -> Option<u32> {
        let (digits, rest) = self.0.split_at_checked(width)?;
        let mut number = 0_u32;
        for &unit in digits {
            let digit = unit.checked_sub(u16::from(b'0'))?;
            if digit > 9 {
                return None;
            }
            number = number.checked_mul(10)?.checked_add(u32::from(digit))?;
        }
        self.0 = rest;
        Some(number)
    }

    fn date(&mut self) -> Option<(Shape, Date)> {
        let mut input = *self;
        let negative = input.eat(b'-');
        let expanded = negative || input.eat(b'+');
        let mut year = i32::try_from(input.digits(if expanded { 6 } else { 4 })?).ok()?;
        if negative {
            if year == 0 {
                return None;
            }
            year = year.checked_neg()?;
        }
        let extended = input.eat(b'-');
        let month = input.digits(2)?;
        let (shape, day) = if input.at_suffix() {
            (Shape::YearMonth, 1)
        } else {
            if extended != input.eat(b'-') {
                return None;
            }
            (Shape::Date, input.digits(2)?)
        };
        let date = Date::new(year, month, day)?;
        *self = input;
        Some((shape, date))
    }

    fn month_day(&mut self) -> Option<Date> {
        let mut input = *self;
        if input.eat(b'-') && !input.eat(b'-') {
            return None;
        }
        let month = input.digits(2)?;
        input.eat(b'-');
        let day = input.digits(2)?;
        if !input.at_suffix() {
            return None;
        }
        let date = Date::new(1972, month, day)?;
        *self = input;
        Some(date)
    }

    fn pair(&mut self, max: u32) -> Option<i64> {
        let value = self.digits(2)?;
        (value <= max).then_some(i64::from(value))
    }

    fn clock(&mut self, allow_leap_second: bool) -> Option<(i64, bool)> {
        let mut seconds = self.pair(23)?.checked_mul(3600)?;
        let extended = self.eat(b':');
        let mut has_seconds = false;
        if extended || self.peek().is_some_and(|c| c.is_ascii_digit()) {
            seconds = seconds.checked_add(self.pair(59)?.checked_mul(60)?)?;
            has_seconds = if extended {
                self.eat(b':')
            } else {
                self.peek().is_some_and(|c| c.is_ascii_digit())
            };
            if has_seconds {
                let second = self.pair(if allow_leap_second { 60 } else { 59 })?;
                seconds = seconds.checked_add(second.min(59))?;
            }
        }
        let mut nanos = seconds.checked_mul(1_000_000_000)?;
        if has_seconds && let Some((value, rest)) = fraction(self.0) {
            nanos = nanos.checked_add(value)?;
            self.0 = rest;
        }
        Some((nanos, has_seconds))
    }

    fn offset(&mut self) -> Option<OffsetMatch> {
        let negative = self.eat(b'-');
        if !negative && !self.eat(b'+') {
            return None;
        }
        let (nanos, has_seconds) = self.clock(false)?;
        let nanos = if negative {
            nanos.checked_neg()?
        } else {
            nanos
        };
        if has_seconds {
            Some(OffsetMatch::Exact(UtcOffset::from_nanoseconds(nanos)?))
        } else {
            let minutes = i16::try_from(nanos.div_euclid(NS_PER_MINUTE)).ok()?;
            Some(OffsetMatch::Minutes(MinuteOffset::new(minutes)?))
        }
    }

    fn zone<E>(
        &mut self,
        check: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<&'a [u16]>, E> {
        if matches!(self.peek(), Some(b'+' | b'-')) {
            let before = *self;
            if let Some(OffsetMatch::Minutes(_)) = self.offset() {
                return Ok(self.consumed(before));
            }
            return Ok(None);
        }
        self.token(Token::Name, check)
    }

    fn token<E>(
        &mut self,
        kind: Token,
        check: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<&'a [u16]>, E> {
        let before = *self;
        let mut first = true;
        while let Some((&unit, rest)) = self.0.split_first() {
            if self.0.len().is_multiple_of(64) {
                check(0)?;
            }
            let Ok(c) = u8::try_from(unit) else { break };
            let separator = matches!((kind, c), (Token::Name, b'/') | (Token::Value, b'-'));
            let valid = match kind {
                Token::Key => {
                    c.is_ascii_lowercase()
                        || c == b'_'
                        || !first && (c.is_ascii_digit() || c == b'-')
                }
                Token::Value => c.is_ascii_alphanumeric(),
                Token::Name => {
                    c.is_ascii_alphabetic()
                        || matches!(c, b'_' | b'.')
                        || !first && (c.is_ascii_digit() || matches!(c, b'+' | b'-'))
                }
            };
            if !valid && (!separator || first) {
                break;
            }
            first = separator;
            self.0 = rest;
        }
        if first {
            return Ok(None);
        }
        Ok(self.consumed(before))
    }
}

#[derive(Clone, Copy)]
enum Token {
    Key,
    Value,
    Name,
}

/// Parse a date or time. Charge the input length before reading any units.
/// Zero-size charges poll for cancellation during unbounded annotation scans.
/// A grammar failure is None. Metering failures propagate unchanged.
pub fn parse<E>(
    input: &[u16],
    goal: Goal,
    mut charge: impl FnMut(usize) -> Result<(), E>,
) -> Result<Option<Parsed<'_>>, E> {
    charge(input.len())?;
    let Some(head) = Head::read(input) else {
        return Ok(None);
    };
    head.finish(Some(goal), &mut charge)
}

/// Parse an offset from a property bag, including sub-minute precision.
/// Its grammar bounds the number of code units inspected.
pub fn offset(input: &[u16]) -> Option<UtcOffset> {
    let mut input = Input(input);
    let numeric = input.offset()?;
    input.0.is_empty().then_some(numeric.offset())
}

/// Extract a calendar from an ISO string or a bare annotation value.
pub fn calendar<E>(
    input: &[u16],
    mut charge: impl FnMut(usize) -> Result<(), E>,
) -> Result<Option<&[u16]>, E> {
    charge(input.len())?;
    if let Some(head) = Head::read(input)
        && let Some(parsed) = head.finish(None, &mut charge)?
    {
        return Ok(Some(parsed.calendar.unwrap_or(ISO)));
    }
    let mut input = Input(input);
    let calendar = input.token(Token::Value, &mut charge)?;
    Ok(calendar.filter(|_| input.0.is_empty()))
}

/// Extract a time zone from a bare identifier, zone annotation, Z or
/// minute-precision offset, in that order. Name resolution is separate.
pub fn time_zone<E>(
    input: &[u16],
    mut charge: impl FnMut(usize) -> Result<(), E>,
) -> Result<Option<&[u16]>, E> {
    charge(input.len())?;
    let mut bare = Input(input);
    if let Some(zone) = bare.zone(&mut charge)?
        && bare.0.is_empty()
    {
        return Ok(Some(zone));
    }
    let Some(head) = Head::read(input) else {
        return Ok(None);
    };
    let implicit = head.implicit_zone;
    let Some(parsed) = head.finish(None, &mut charge)? else {
        return Ok(None);
    };
    Ok(parsed.zone.or(implicit))
}

/// Consume a `TemporalDecimalFraction` prefix and scale it to billionths.
/// Both clocks and durations require a dot or comma and one to nine digits.
pub fn fraction(input: &[u16]) -> Option<(i64, &[u16])> {
    let mut input = Input(input);
    if !input.eat(b'.') && !input.eat(b',') {
        return None;
    }
    let mut nanos = i64::from(input.digits(1)?);
    for _ in 1..9 {
        nanos = nanos.checked_mul(10)?;
        if input.peek().is_some_and(|c| c.is_ascii_digit()) {
            nanos = nanos.checked_add(i64::from(input.digits(1)?))?;
        }
    }
    if input.peek().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((nanos, input.0))
}
