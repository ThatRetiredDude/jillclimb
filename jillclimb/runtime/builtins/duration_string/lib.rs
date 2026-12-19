//! Exact ISO 8601 duration parsing and formatting.

#![no_std]

use core::fmt::Write;

use jillclimb_binary::{from_int64, to_int64};
use jillclimb_decimal::write_unsigned;
use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{FractionDigits, NS_PER_SECOND};
use jillclimb_temporal_format::Fraction;
use jillclimb_temporal_parse::fraction;
use jillclimb_utf16::Writer;

/// Years, months and weeks each fit in 32 bits. The absolute total of
/// days through nanoseconds is less than 2^53 seconds. Bound each field
/// separately even though they cannot all be maximal at once.
pub const MAX_UNITS: usize =
    "-P4294967295Y4294967295M4294967295W104249991374DT2501999792983H150119987579016M9007199254740991.999999999S".len();

#[derive(Default)]
struct Components {
    fields: [f64; 10],
    last: Option<Unit>,
}

impl Components {
    fn insert(&mut self, unit: Unit, whole: i64, fraction: Option<i64>) -> Option<()> {
        if self.last.is_some_and(|last| last >= unit) {
            return None;
        }
        self.last = Some(unit);
        let mut fields = Unit::ALL.into_iter().zip(&mut self.fields);
        let (_, field) = fields.find(|(u, _)| *u == unit)?;
        *field = from_int64(whole);
        if let Some(fraction) = fraction {
            // The grammar bounds the fraction to nine digits. Scaling its
            // integer billionths avoids rounding fractional hours and minutes.
            let scale = unit.nanoseconds()?.div_euclid(NS_PER_SECOND);
            let mut nanos = fraction.checked_mul(scale)?;
            for (unit, field) in fields {
                let scale = unit.nanoseconds()?;
                *field = from_int64(nanos.checked_div(scale)?);
                nanos = nanos.checked_rem(scale)?;
            }
        }
        Some(())
    }
}

fn designator(unit: u16, time: bool) -> Option<Unit> {
    match (u8::try_from(unit).ok()?.to_ascii_uppercase(), time) {
        (b'Y', false) => Some(Unit::Year),
        (b'M', false) => Some(Unit::Month),
        (b'W', false) => Some(Unit::Week),
        (b'D', false) => Some(Unit::Day),
        (b'H', true) => Some(Unit::Hour),
        (b'M', true) => Some(Unit::Minute),
        (b'S', true) => Some(Unit::Second),
        _ => None,
    }
}

/// Charge the whole string before parsing. Zero-size charges poll for
/// cancellation while consuming arbitrary runs of leading zeros.
pub fn parse<E>(
    input: &[u16],
    mut charge: impl FnMut(usize) -> Result<(), E>,
) -> Result<Option<Duration>, E> {
    charge(input.len())?;
    let (negative, input) = match input {
        [0x2d, rest @ ..] => (true, rest),
        [0x2b, rest @ ..] => (false, rest),
        _ => (false, input),
    };
    let [0x50 | 0x70, rest @ ..] = input else {
        return Ok(None);
    };
    let mut input = rest;
    let mut components = Components::default();
    let mut time = false;
    loop {
        if let [0x54 | 0x74, rest @ ..] = input {
            if time {
                return Ok(None);
            }
            time = true;
            input = rest;
        }
        if !matches!(input.first(), Some(0x30..=0x39)) {
            return Ok(None);
        }
        let mut whole = 0_i64;
        while let [digit @ 0x30..=0x39, rest @ ..] = input {
            if input.len().is_multiple_of(64) {
                charge(0)?;
            }
            // All integral string fields are strictly less than 2^53.
            // A larger integer cannot round back into the valid domain.
            whole = whole
                .saturating_mul(10)
                .saturating_add(i64::from(digit.saturating_sub(0x30)));
            if whole >= 1 << 53 {
                return Ok(None);
            }
            input = rest;
        }
        let mut decimal = None;
        if let Some((value, rest)) = fraction(input) {
            decimal = Some(value);
            input = rest;
        }
        let Some((&letter, rest)) = input.split_first() else {
            return Ok(None);
        };
        let Some(unit) = designator(letter, time) else {
            return Ok(None);
        };
        if decimal.is_some() && (!time || !rest.is_empty()) {
            return Ok(None);
        }
        if components.insert(unit, whole, decimal).is_none() {
            return Ok(None);
        }
        input = rest;
        if input.is_empty() {
            break;
        }
    }
    let Some(duration) = Duration::new(components.fields) else {
        return Ok(None);
    };
    Ok(Some(if negative {
        duration.negated()
    } else {
        duration
    }))
}

/// Emit the unbalanced years through minutes and combine seconds through
/// nanoseconds exactly. The caller applies any requested rounding first.
pub fn format(
    duration: Duration,
    precision: Option<FractionDigits>,
    scratch: &mut [u16; MAX_UNITS],
) -> Option<&[u16]> {
    let sign = duration.sign();
    let mut out = Writer::new(scratch);
    out.write_str(if sign < 0 { "-P" } else { "P" }).ok()?;
    let mut time = false;
    let mut seconds_duration = duration.day_time().checked_abs()?;
    for (unit, suffix) in Unit::ALL.into_iter().zip(['Y', 'M', 'W', 'D', 'H', 'M']) {
        let n = to_int64(duration.field(unit).abs());
        if n == 0 {
            continue;
        }
        if unit >= Unit::Hour && !time {
            out.write_char('T').ok()?;
            time = true;
        }
        write_unsigned(&mut out, n).ok()?;
        out.write_char(suffix).ok()?;
        if let Some(scale) = unit.nanoseconds() {
            seconds_duration =
                seconds_duration.checked_sub(i128::from(n).checked_mul(i128::from(scale))?)?;
        }
    }
    if seconds_duration != 0 || sign == 0 || precision.is_some() {
        if !time {
            out.write_char('T').ok()?;
        }
        let scale = i128::from(NS_PER_SECOND);
        let seconds = seconds_duration.div_euclid(scale);
        let nanos = u32::try_from(seconds_duration.rem_euclid(scale)).ok()?;
        let fraction = Fraction::new(nanos, precision)?;
        write_unsigned(&mut out, seconds).ok()?;
        write!(out, "{fraction}S").ok()?;
    }
    let written = MAX_UNITS.checked_sub(out.remaining())?;
    scratch.get(..written)
}
