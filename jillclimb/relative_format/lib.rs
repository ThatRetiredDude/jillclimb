//! Partition relative times using the English CLDR fields and the shared
//! default `NumberFormat` and `PluralRules` precision.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use number_localize::{Localized, Part};
use number_round::{Invalid, WIDTH};
use number_style::{Options as Number, PluralKind, Sign};
use policy::Fault;
use relative_style::{Numeric, Options, Style};

const UNITS: &[Unit] = include!("patterns.in");

/// No guest data is borrowed. The two output passes visit the same fields.
pub struct Relative<'a>(Body<'a>);

impl<'a> Relative<'a> {
    pub fn new(
        value: f64,
        unit: &Unit,
        options: Options,
        output: &'a mut [u8; WIDTH],
    ) -> Result<Self, Invalid> {
        if !value.is_finite() {
            return Err(Invalid);
        }
        let fields = match options.style {
            Style::Long => &unit.long,
            Style::Short => &unit.short,
            Style::Narrow => &unit.narrow,
        };
        // Auto matches exact keys before rounding. Both zeros stringify to "0".
        if options.numeric == Numeric::Auto {
            for &(key, literal) in fields.names {
                if value.partial_cmp(&f64::from(key)) == Some(Ordering::Equal) {
                    return Ok(Self(Body::Literal(literal)));
                }
            }
        }
        // Tense carries the sign, including the sign of negative zero.
        let forms = if value.is_sign_negative() {
            &fields.past
        } else {
            &fields.future
        };
        let number = Number {
            system: options.system,
            sign: Sign::Never,
            ..Number::default()
        };
        // PartitionRelativeTimePattern rounds the exact mathematical value.
        let amount = Localized::real(value, number, output)?;
        let pattern = if amount.category(PluralKind::Cardinal) == "one" {
            forms.one
        } else {
            forms.other
        };
        Ok(Self(Body::Number {
            amount,
            pattern,
            unit: unit.name,
        }))
    }

    /// Only number parts carry the canonical singular unit.
    pub fn parts<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Option<&'static str>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match &self.0 {
            Body::Literal(text) => emit("literal", Part::Text(text), None),
            Body::Number {
                amount,
                pattern,
                unit,
            } => {
                if !pattern.before.is_empty() {
                    emit("literal", Part::Text(pattern.before), None)?;
                }
                amount.parts(|kind, part| emit(kind, part, Some(unit)))?;
                if !pattern.after.is_empty() {
                    emit("literal", Part::Text(pattern.after), None)?;
                }
                Ok(())
            }
        }
    }
}

enum Body<'a> {
    Literal(&'static str),
    Number {
        amount: Localized<'a>,
        pattern: Pattern,
        unit: &'static str,
    },
}

pub struct Unit {
    name: &'static str,
    long: Fields,
    short: Fields,
    narrow: Fields,
}

impl Unit {
    /// All eight units accept their singular spelling and a single final s.
    pub fn parse(text: &[u16]) -> Option<&'static Self> {
        let name = text.strip_suffix(&[u16::from(b's')]).unwrap_or(text);
        UNITS
            .iter()
            .find(|unit| unit.name.encode_utf16().eq(name.iter().copied()))
    }
}

struct Fields {
    names: &'static [(i8, &'static str)],
    past: Forms,
    future: Forms,
}

struct Forms {
    one: Pattern,
    other: Pattern,
}

#[derive(Clone, Copy)]
struct Pattern {
    before: &'static str,
    after: &'static str,
}
