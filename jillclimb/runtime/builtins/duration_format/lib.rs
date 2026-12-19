//! Localized duration parts. Named units and numeric clock fields share the
//! same number patterns, including digit substitution and localized signs.

#![no_std]

use jillclimb_duration::{Duration, Unit};
use jillclimb_duration_style::{Options, Style, UnitStyle};
use jillclimb_number_localize::Localized;
use jillclimb_number_round::{Magnitude, WIDTH};
use jillclimb_number_style::{DigitOptions, Grouping, Precision, Range, RoundingMode, UnitDisplay};
use jillclimb_number_unit::SingleUnit;
use jillclimb_numbering_system::System;
use jillclimb_policy::Fault;

pub use jillclimb_number_localize::Part;

// IsValidDuration bounds the total at less than 2^53 × 10^9 nanoseconds.
const DIGITS: usize = 25;
const CLOCK: Clock = include!("clock.in");

struct Clock {
    ordinary: &'static str,
    extended: &'static str,
}

impl Clock {
    const fn separator(&self, system: System) -> &'static str {
        if matches!(system, System::Arabext) {
            self.extended
        } else {
            self.ordinary
        }
    }
}

struct Layout {
    visible: [bool; 10],
    items: usize,
}

impl Layout {
    // A numeric clock occupies one list position. Fold fractional
    // fields into their parent before determining which items are visible.
    fn new(duration: Duration, options: Options) -> Option<Self> {
        let mut visible = [false; 10];
        let mut items = 0_usize;
        let mut fraction = false;
        let mut clock = false;
        // Reverse the equal-length arrays separately. Reversing Zip retains
        // its assertion about how many items remain in each iterator.
        let fields = Unit::ALL
            .into_iter()
            .rev()
            .zip(options.units().into_iter().rev());
        for (((unit, field), value), shown) in fields
            .zip(duration.fields().into_iter().rev())
            .zip(visible.iter_mut().rev())
        {
            let numeric = field.style.numeric();
            if numeric && unit > Unit::Second {
                fraction |= value != 0.0;
                continue;
            }
            *shown = field.always || value != 0.0 || fraction;
            fraction = false;
            if *shown {
                if !numeric || !clock {
                    items = items.checked_add(1)?;
                }
                clock = numeric;
            }
        }
        let [_, _, _, _, hours, ..] = options.units();
        let [_, _, _, _, hour, minute, second, ..] = &mut visible;
        // Keep the intervening zero in a displayed hours-to-seconds clock.
        *minute |= hours.style.numeric() && *hour && *second;
        Some(Self { visible, items })
    }
}

/// Visit each part in order, with its unit if it belongs to a number.
/// The caller meters and consumes the part before the next field is built.
pub fn parts<E>(
    duration: Duration,
    options: Options,
    mut emit: impl FnMut(&'static str, Part<'_>, Option<&'static str>) -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    let layout = Layout::new(duration, options).ok_or(Fault::Overflow)?;
    let style = match options.style() {
        Style::Long => jillclimb_list_style::Style::Long,
        Style::Short | Style::Digital => jillclimb_list_style::Style::Short,
        Style::Narrow => jillclimb_list_style::Style::Narrow,
    };
    let list = jillclimb_list_style::Format::new(jillclimb_list_style::Type::Unit, style)
        .with_locale(options.locale());
    let mut previous = None;
    let mut index = 0_usize;
    let mut fields = Unit::ALL
        .into_iter()
        .zip(options.units())
        .zip(layout.visible)
        .peekable();
    while let Some(((unit, field), visible)) = fields.next() {
        if !visible {
            continue;
        }
        let fractional = fields
            .peek()
            .is_some_and(|((next, u), _)| *next > Unit::Second && u.style.numeric());
        let mut value = duration
            .integer(unit)
            .ok_or(Fault::InvalidState)?
            .unsigned_abs();
        let mut places = 0_i32;
        if fractional {
            // Combine unbalanced subsecond fields *before* truncating.
            // All remaining units use fractional style by construction.
            for ((next, _), _) in fields.by_ref() {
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
        let numeric = field.style.numeric();
        if let Some(prev) = previous {
            let join = if prev && numeric {
                Some(CLOCK.separator(options.system()))
            } else {
                index = index.checked_add(1).ok_or(Fault::Overflow)?;
                list.separator(layout.items, index)
            };
            if let Some(text) = join {
                emit("literal", Part::Text(text), None)?;
            }
        }
        // Only the first displayed unit carries the sign, even when zero.
        let negative = previous.is_none() && duration.sign() < 0;
        previous = Some(numeric);
        let measure = measurement(unit);
        let number =
            number_options(options, measure, field.style, fractional).ok_or(Fault::InvalidState)?;
        let mut digits = [0; DIGITS];
        let magnitude = magnitude(value, places, &mut digits).ok_or(Fault::InvalidState)?;
        let mut rounded = [0; WIDTH];
        let formatted = Localized::decimal(magnitude, negative, number, &mut rounded)
            .map_err(|_| Fault::InvalidState)?;
        formatted.parts(|kind, text| emit(kind, text, Some(measure.name())))?;
    }
    Ok(())
}

const fn measurement(unit: Unit) -> SingleUnit {
    match unit {
        Unit::Year => SingleUnit::Year,
        Unit::Month => SingleUnit::Month,
        Unit::Week => SingleUnit::Week,
        Unit::Day => SingleUnit::Day,
        Unit::Hour => SingleUnit::Hour,
        Unit::Minute => SingleUnit::Minute,
        Unit::Second => SingleUnit::Second,
        Unit::Millisecond => SingleUnit::Millisecond,
        Unit::Microsecond => SingleUnit::Microsecond,
        Unit::Nanosecond => SingleUnit::Nanosecond,
    }
}

fn number_options(
    options: Options,
    measure: SingleUnit,
    style: UnitStyle,
    fractional: bool,
) -> Option<jillclimb_number_style::Options> {
    let display = match style {
        UnitStyle::Short => Some(UnitDisplay::Short),
        UnitStyle::Long => Some(UnitDisplay::Long),
        UnitStyle::Narrow => Some(UnitDisplay::Narrow),
        UnitStyle::Numeric | UnitStyle::TwoDigit => None,
    };
    let mut number = jillclimb_number_style::Options {
        locale: options.locale(),
        system: options.system(),
        mode: RoundingMode::Trunc,
        ..jillclimb_number_style::Options::default()
    };
    if let Some(display) = display {
        number.style = jillclimb_number_style::Style::Unit {
            unit: jillclimb_number_unit::Unit::single(measure),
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
