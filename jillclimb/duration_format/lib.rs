//! English duration parts. Named units and numeric clock fields share the
//! same number patterns, including digit substitution and localized signs.

#![no_std]
#![forbid(unsafe_code)]

use duration::{Duration, Unit};
use duration_style::{Options, Style, UnitStyle};
use number_localize::Localized;
use number_round::{Magnitude, WIDTH};
use number_style::{DigitOptions, Grouping, Precision, Range, RoundingMode, UnitDisplay};
use policy::Fault;

pub use number_localize::Part;

// IsValidDuration bounds the total at less than 2^53 × 10^9 nanoseconds.
const DIGITS: usize = 25;

/// Visit each part in order, with its unit if it belongs to a number.
/// The caller meters and consumes the part before the next field is built.
pub fn parts<E>(
    duration: Duration,
    options: Options,
    mut emit: impl FnMut(&'static str, Part<'_>, Option<&'static str>) -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    let units = options.units();
    let [_, _, _, _, hours, _, seconds, ..] = units;
    let [_, _, _, _, hour, _, rest @ ..] = duration.fields();
    let minutes_required = hours.style.numeric()
        && (hours.always || hour != 0.0)
        && (seconds.always || rest.into_iter().any(|v| v != 0.0));
    let list = match options.style() {
        Style::Long => list_style::Style::Long,
        Style::Short | Style::Digital => list_style::Style::Short,
        Style::Narrow => list_style::Style::Narrow,
    };
    let mut previous = None;
    let mut fields = Unit::ALL.into_iter().zip(units).peekable();
    while let Some((unit, field)) = fields.next() {
        let fractional = fields
            .peek()
            .is_some_and(|(next, u)| *next > Unit::Second && u.style.numeric());
        let mut value = duration
            .integer(unit)
            .ok_or(Fault::InvalidState)?
            .unsigned_abs();
        let mut places = 0_i32;
        if fractional {
            // Combine unbalanced subsecond fields *before* truncating.
            // All remaining units use fractional style by construction.
            for (next, _) in fields.by_ref() {
                let n = duration
                    .integer(next)
                    .ok_or(Fault::InvalidState)?
                    .unsigned_abs();
                value = value
                    .checked_mul(1000)
                    .and_then(|v| v.checked_add(n))
                    .ok_or(Fault::Overflow)?;
                places = places.checked_add(3).ok_or(Fault::Overflow)?;
            }
        }
        if value == 0 && !field.always && !(minutes_required && unit == Unit::Minute) {
            continue;
        }
        let numeric = field.style.numeric();
        if let Some(prev) = previous {
            let join = if prev && numeric {
                ":"
            } else {
                list.unit_separator()
            };
            emit("literal", Part::Text(join), None)?;
        }
        // Only the first displayed unit carries the sign, even when zero.
        let negative = previous.is_none() && duration.sign() < 0;
        previous = Some(numeric);
        let name = unit.plural().trim_end_matches('s');
        let number =
            number_options(options, name, field.style, fractional).ok_or(Fault::InvalidState)?;
        let mut digits = [0; DIGITS];
        let magnitude = magnitude(value, places, &mut digits).ok_or(Fault::InvalidState)?;
        let mut rounded = [0; WIDTH];
        let formatted = Localized::decimal(magnitude, negative, number, &mut rounded)
            .map_err(|_| Fault::InvalidState)?;
        formatted.parts(|kind, text| emit(kind, text, Some(name)))?;
    }
    Ok(())
}

fn number_options(
    options: Options,
    name: &str,
    style: UnitStyle,
    fractional: bool,
) -> Option<number_style::Options> {
    let display = match style {
        UnitStyle::Short => Some(UnitDisplay::Short),
        UnitStyle::Long => Some(UnitDisplay::Long),
        UnitStyle::Narrow => Some(UnitDisplay::Narrow),
        UnitStyle::Numeric | UnitStyle::TwoDigit => None,
    };
    let mut number = number_style::Options {
        system: options.system(),
        mode: RoundingMode::Trunc,
        ..number_style::Options::default()
    };
    if let Some(display) = display {
        number.style = number_style::Style::Unit {
            unit: number_unit::Unit::single(name)?,
            display,
        };
    } else {
        number.grouping = Grouping::Off;
    }
    let integer = if style == UnitStyle::TwoDigit { 2 } else { 1 };
    let precision = if fractional {
        Range {
            min: options.digits().unwrap_or(0),
            max: options.digits().unwrap_or(9),
        }
    } else {
        Range { min: 0, max: 0 }
    };
    number.digits = DigitOptions::new(integer, Precision::Fraction(precision), 1).ok()?;
    Some(number)
}

fn magnitude(mut value: u128, places: i32, digits: &mut [u8; DIGITS]) -> Option<Magnitude<'_>> {
    if value == 0 {
        return Magnitude::new(b"0", 0, false).ok();
    }
    let mut start = DIGITS;
    while value != 0 {
        start = start.checked_sub(1)?;
        let digit = u8::try_from(value.rem_euclid(10)).ok()?;
        *digits.get_mut(start)? = b'0'.checked_add(digit)?;
        value = value.div_euclid(10);
    }
    let used = digits.get(start..)?;
    let count = i32::try_from(used.len()).ok()?;
    Magnitude::new(used, count.checked_sub(1)?.checked_sub(places)?, false).ok()
}
