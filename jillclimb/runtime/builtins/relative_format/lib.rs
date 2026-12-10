//! Partition relative times using localized CLDR fields and the shared
//! default `NumberFormat` and `PluralRules` precision.
#![no_std]

use core::cmp::Ordering;

use jillclimb_number_data::{Forms, Label, Table};
use jillclimb_number_locale::Families;
use jillclimb_number_localize::{Localized, Part};
use jillclimb_number_round::WIDTH;
use jillclimb_number_style::{
    Options as Number, PluralCategory as Category, PluralLocale, PluralSelector, Sign,
};
use jillclimb_policy::Fault;
use jillclimb_relative_style::{Locale, Numeric, Options, Style};

const UNITS: &[Unit] = include!("patterns.in");

/// No guest data is borrowed. The two output passes visit the same fields.
pub struct Relative<'a>(Body<'a>);

impl<'a> Relative<'a> {
    pub fn new<E>(
        value: f64,
        unit: &Unit,
        options: Options,
        output: &'a mut [u8; WIDTH],
        charge: impl FnOnce(usize) -> Result<(), Fault<E>>,
    ) -> Result<Self, Fault<E>> {
        if !value.is_finite() {
            return Err(Fault::InvalidState);
        }
        let fields = unit.fields(options.locale, options.style);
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
            locale: options.locale,
            system: options.system,
            sign: Sign::Never,
            ..Number::default()
        };
        // PartitionRelativeTimePattern rounds the exact mathematical value.
        let amount = Localized::real(value, number, output).map_err(|_| Fault::InvalidState)?;
        let rules = PluralSelector {
            locale: PluralLocale::lookup(Table::get(options.locale).plural)
                .ok_or(Fault::InvalidState)?,
            ..PluralSelector::default()
        };
        let body = match forms.get(amount.select(rules, charge)?) {
            Pattern::Literal(text) => Body::Literal(text),
            Pattern::Number(pattern) => Body::Number {
                amount,
                pattern,
                unit: unit.name,
            },
        };
        Ok(Self(body))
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
        pattern: Label,
        unit: &'static str,
    },
}

pub struct Unit {
    name: &'static str,
    families: Families<Widths>,
}

impl Unit {
    /// All eight units accept their singular spelling and a single final s.
    pub fn parse(text: &[u16]) -> Option<&'static Self> {
        let name = text.strip_suffix(&[u16::from(b's')]).unwrap_or(text);
        UNITS
            .iter()
            .find(|unit| unit.name.encode_utf16().eq(name.iter().copied()))
    }

    const fn fields(&self, locale: Locale, style: Style) -> &'static Fields {
        let widths = self.families.get(locale);
        match style {
            Style::Long => widths.long,
            Style::Short => widths.short,
            Style::Narrow => widths.narrow,
        }
    }
}

struct Widths {
    long: &'static Fields,
    short: &'static Fields,
    narrow: &'static Fields,
}

struct Fields {
    names: &'static [(i8, &'static str)],
    past: Forms<Pattern>,
    future: Forms<Pattern>,
}

/// Inflected phrases can express the count without a numeric part.
#[derive(Clone, Copy)]
enum Pattern {
    Literal(&'static str),
    Number(Label),
}
