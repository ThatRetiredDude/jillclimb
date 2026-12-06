//! Ordered, validated arguments of an Intl.Locale constructor.
#![forbid(unsafe_code)]
#![no_std]

use binary::to_uint32;
use call::ErrorKind;
use canonical_tag::{Error, Overrides};
use coerce::Text;
use heap::Strings;
use language_tag::{Keyword, LanguageField, LanguageTag};
use policy::{Budget, Fault, Host, Resource};
use value::{BigIntId, StringId, Value};

const ORDER: [Field; 11] = [
    Field::Base(LanguageField::Language),
    Field::Base(LanguageField::Script),
    Field::Base(LanguageField::Region),
    Field::Base(LanguageField::Variants),
    Field::Key(Keyword::Calendar),
    Field::Key(Keyword::Collation),
    Field::Key(Keyword::FirstDayOfWeek),
    Field::Key(Keyword::HourCycle),
    Field::Key(Keyword::CaseFirst),
    Field::Key(Keyword::Numeric),
    Field::Key(Keyword::NumberingSystem),
];

/// Stable across guest calls and relocation of every heap buffer.
/// Validation happens before the next option getter can run.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    tag: Saved,
    fields: [Option<Saved>; ORDER.len()],
    next: u8,
}

impl Settings {
    /// The caller has already performed any observable `ToPrimitive` step.
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        value: Value,
    ) -> Result<Result<Self, ErrorKind>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(text) = Text::new(value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let units = text.units(strings)?;
        if LanguageTag::parse(units, || budget.charge(host, Resource::Fuel, 1))?.is_none() {
            return Ok(Err(ErrorKind::Range));
        }
        Ok(Ok(Self {
            tag: Saved::retain(value)?,
            fields: [None; ORDER.len()],
            next: 0,
        }))
    }

    pub fn name(&self) -> Option<&'static str> {
        ORDER.get(usize::from(self.next)).map(|field| field.name())
    }

    pub fn numeric(&self) -> bool {
        matches!(
            ORDER.get(usize::from(self.next)),
            Some(Field::Key(Keyword::Numeric))
        )
    }

    /// None denotes a missing property. An explicit primitive undefined
    /// returned by an object's conversion still goes through `ToString`.
    pub fn accept<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        value: Option<Value>,
    ) -> Result<Result<(), ErrorKind>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let index = usize::from(self.next);
        let &field = ORDER.get(index).ok_or(Fault::InvalidState)?;
        if let Some(value) = value {
            let Some(text) = Text::new(value)? else {
                return Ok(Err(ErrorKind::Type));
            };
            let units = text.units(strings)?;
            let saved = if let Field::Key(Keyword::FirstDayOfWeek) = field
                && let Some(day) = weekday(units)
            {
                Saved::Day(day)
            } else {
                let mut parsed = Overrides::default();
                if !field.add(&mut parsed, units, || {
                    budget.charge(host, Resource::Fuel, 1)
                })? {
                    return Ok(Err(ErrorKind::Range));
                }
                Saved::retain(value)?
            };
            *self.fields.get_mut(index).ok_or(Fault::InvalidState)? = Some(saved);
        }
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Ok(()))
    }

    pub fn write<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        let mut tag_literal = [0; 8];
        let units = self.tag.units(strings, &mut tag_literal)?;
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let tag = LanguageTag::parse(units, &mut step)?.ok_or(Fault::InvalidState)?;
        let mut inline = [[0u16; 8]; ORDER.len()];
        let mut options = Overrides::default();
        for ((field, saved), literal) in ORDER.into_iter().zip(&self.fields).zip(&mut inline) {
            if let Some(value) = saved {
                let units = value.units(strings, literal)?;
                if !field.add(&mut options, units, &mut step)? {
                    return Err(Fault::InvalidState);
                }
            }
        }
        options.apply(tag, output, step).map_err(fault)
    }
}

#[derive(Clone, Copy)]
enum Field {
    Base(LanguageField),
    Key(Keyword),
}

impl Field {
    const fn name(self) -> &'static str {
        match self {
            Self::Base(LanguageField::Language) => "language",
            Self::Base(LanguageField::Script) => "script",
            Self::Base(LanguageField::Region) => "region",
            Self::Base(LanguageField::Variants) => "variants",
            Self::Key(Keyword::Calendar) => "calendar",
            Self::Key(Keyword::Collation) => "collation",
            Self::Key(Keyword::FirstDayOfWeek) => "firstDayOfWeek",
            Self::Key(Keyword::HourCycle) => "hourCycle",
            Self::Key(Keyword::CaseFirst) => "caseFirst",
            Self::Key(Keyword::Numeric) => "numeric",
            Self::Key(Keyword::NumberingSystem) => "numberingSystem",
        }
    }

    fn add<'a, E>(
        self,
        options: &mut Overrides<'a>,
        units: &'a [u16],
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        let is = |text: &str| units.iter().copied().eq(text.encode_utf16());
        match self {
            Self::Base(field) => options.language(field, units, step),
            Self::Key(Keyword::HourCycle) if !["h11", "h12", "h23", "h24"].into_iter().any(is) => {
                Ok(false)
            }
            Self::Key(Keyword::CaseFirst) if !["upper", "lower", "false"].into_iter().any(is) => {
                Ok(false)
            }
            Self::Key(key) => options.keyword(key, units, step),
        }
    }
}

// Only String inputs can yield unbounded, syntactically valid values.
// A finite Number whose spelling passes this grammar is a nonnegative
// integer of at most eight digits. Retain it exactly, without interning
// temporary strings or putting guest-sized text in the continuation.
#[derive(Clone, Copy, Debug)]
enum Saved {
    String(StringId),
    Integer(u32),
    Boolean(bool),
    Day([u8; 3]),
    Null,
    Nan,
    Infinity,
}

impl Saved {
    fn retain<E>(value: Value) -> Result<Self, Fault<E>> {
        Ok(match value {
            Value::String(id) => Self::String(id),
            Value::Boolean(b) => Self::Boolean(b),
            Value::Null => Self::Null,
            Value::Number(n) if n.is_nan() => Self::Nan,
            Value::Number(f64::INFINITY) => Self::Infinity,
            Value::Number(n) => {
                let integer = to_uint32(n);
                if n != 0.0 && f64::from(integer).to_bits() != n.to_bits() {
                    return Err(Fault::InvalidState);
                }
                Self::Integer(integer)
            }
            Value::BigInt(id) if id == BigIntId::new(0) => Self::Integer(0),
            Value::BigInt(_) | Value::Symbol(_) | Value::Undefined | Value::Object(_) => {
                return Err(Fault::InvalidState);
            }
        })
    }

    fn units<'a, E>(
        self,
        strings: Strings<'a>,
        inline: &'a mut [u16; 8],
    ) -> Result<&'a [u16], Fault<E>> {
        let raw = match self {
            Self::String(id) => return strings.get(id).ok_or(Fault::InvalidState),
            Self::Day(day) => {
                let dest = inline.get_mut(..day.len()).ok_or(Fault::InvalidState)?;
                for (out, unit) in dest.iter_mut().zip(day) {
                    *out = u16::from(unit);
                }
                return Ok(dest);
            }
            Self::Integer(n) => Value::Number(f64::from(n)),
            Self::Boolean(b) => Value::Boolean(b),
            Self::Null => Value::Null,
            Self::Nan => Value::Number(f64::NAN),
            Self::Infinity => Value::Number(f64::INFINITY),
        };
        let text = Text::new(raw)?.ok_or(Fault::InvalidState)?;
        let units = text.units(strings)?;
        let dest = inline.get_mut(..units.len()).ok_or(Fault::InvalidState)?;
        for (out, &unit) in dest.iter_mut().zip(units) {
            *out = unit;
        }
        Ok(dest)
    }
}

pub fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(e) => e,
    }
}

const fn weekday(input: &[u16]) -> Option<[u8; 3]> {
    match input {
        [0x30 | 0x37] => Some(*b"sun"),
        [0x31] => Some(*b"mon"),
        [0x32] => Some(*b"tue"),
        [0x33] => Some(*b"wed"),
        [0x34] => Some(*b"thu"),
        [0x35] => Some(*b"fri"),
        [0x36] => Some(*b"sat"),
        _ => None,
    }
}
