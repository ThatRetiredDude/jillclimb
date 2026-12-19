//! ECMAScript primitive conversions. `Ok(None)` requests a guest
//! `TypeError`. A `Fault` always terminates the operation.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{BigIntId, PropertyKey, StringId, Value};

// The longest decimal spelling of a Number includes a sign, "0.",
// five leading zeroes and at most 17 significant digits.
const INLINE: usize = 25;

/// Classify a primitive before property lookup or string conversion.
/// Nonzero `BigInt` values require a table lookup, and objects require `ToPrimitive`.
#[derive(Clone, Copy, Debug)]
pub enum PrimitiveKey {
    Stored(PropertyKey),
    Inline(InlinePrimitive),
}

impl PrimitiveKey {
    pub fn new<E>(value: Value) -> Result<Self, Fault<E>> {
        let inline = match value {
            Value::String(id) => return Ok(Self::Stored(PropertyKey::String(id))),
            Value::Symbol(id) => return Ok(Self::Stored(PropertyKey::Symbol(id))),
            Value::Undefined => InlinePrimitive::Undefined,
            Value::Null => InlinePrimitive::Null,
            Value::Boolean(value) => InlinePrimitive::Boolean(value),
            Value::Number(value) => InlinePrimitive::Number(value),
            Value::BigInt(id) if id == BigIntId::new(0) => InlinePrimitive::BigIntZero,
            Value::Object(_) | Value::BigInt(_) => return Err(Fault::Unsupported),
        };
        Ok(Self::Inline(inline))
    }
}

/// Can be spelled without guest storage or observable conversion.
#[derive(Clone, Copy, Debug)]
pub enum InlinePrimitive {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    BigIntZero,
}

impl InlinePrimitive {
    pub const fn value(self) -> Value {
        match self {
            Self::Undefined => Value::Undefined,
            Self::Null => Value::Null,
            Self::Boolean(b) => Value::Boolean(b),
            Self::Number(n) => Value::Number(n),
            Self::BigIntZero => Value::BigInt(BigIntId::new(0)),
        }
    }

    pub fn spell<E>(self) -> Result<InlineText, Fault<E>> {
        let number;
        let ascii: &[u8] = match self {
            Self::Undefined => b"undefined",
            Self::Null => b"null",
            Self::Boolean(true) => b"true",
            Self::Boolean(false) => b"false",
            Self::Number(value) => {
                number = jillclimb_number::decimal(value).map_err(|_| Fault::InvalidState)?;
                number.as_bytes()
            }
            Self::BigIntZero => b"0",
        };
        let mut units = [0; INLINE];
        let len = ascii.len();
        let dest = units.get_mut(..len).ok_or(Fault::InvalidState)?;
        for (unit, &byte) in dest.iter_mut().zip(ascii) {
            *unit = u16::from(byte);
        }
        Ok(InlineText { units, len })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InlineText {
    units: [u16; INLINE],
    len: usize,
}

impl InlineText {
    pub fn units<E>(&self) -> Result<&[u16], Fault<E>> {
        self.units.get(..self.len).ok_or(Fault::InvalidState)
    }
}

/// A primitive spelling that survives heap growth without borrowing or
/// allocating guest storage. Callers meter each conversion and output copy.
#[derive(Clone, Copy, Debug)]
pub enum Text {
    Stored(StringId),
    Inline(InlineText),
}

impl Text {
    /// Maximum number of UTF-16 units in an inline primitive spelling.
    /// Stored strings and nonzero `BigInt` values have no such bound.
    pub const INLINE_UNITS: usize = INLINE;

    pub fn new<E>(value: Value) -> Result<Option<Self>, Fault<E>> {
        match PrimitiveKey::new(value)? {
            PrimitiveKey::Stored(PropertyKey::String(id)) => Ok(Some(Self::Stored(id))),
            PrimitiveKey::Stored(PropertyKey::Symbol(_)) => Ok(None),
            PrimitiveKey::Inline(value) => Ok(Some(Self::Inline(value.spell()?))),
        }
    }

    /// The observable conversion already completed. A Symbol here would
    /// violate that precondition and cannot request a guest `TypeError`.
    pub fn converted<E>(value: Value) -> Result<Self, Fault<E>> {
        Self::new(value)?.ok_or(Fault::InvalidState)
    }

    pub fn units<'a, E>(&'a self, strings: Strings<'a>) -> Result<&'a [u16], Fault<E>> {
        match self {
            Self::Stored(id) => strings.get(*id).ok_or(Fault::InvalidState),
            Self::Inline(text) => text.units(),
        }
    }

    /// Inline primitive spellings can be borrowed across heap growth.
    /// A stored string must instead be resolved by its realm-local handle.
    pub fn inline(&self) -> Option<&[u16]> {
        match self {
            Self::Inline(InlineText { units, len }) => units.get(..*len),
            Self::Stored(_) => None,
        }
    }

    /// Use one pre-reserved slot and the length of the inline spelling.
    /// Stored strings do not consume capacity.
    pub fn intern<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Stored(id) => {
                budget.check(host)?;
                heap.string(*id)?;
                Ok(*id)
            }
            Self::Inline(text) => heap.intern(host, budget, text.units()?),
        }
    }
}

/// Ordinary reads can inspect a primitive spelling without interning a
/// new string. Guest calls and persistent properties need a retained key.
#[derive(Clone, Copy, Debug)]
pub enum PropertyName<'a> {
    Existing(PropertyKey),
    Unstored(&'a [u16]),
}

impl<'a> PropertyName<'a> {
    /// Resolve the result of observable primitive conversion. Only the
    /// caller's inline storage can be borrowed across heap growth.
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        primitive: Value,
        text: &'a mut Option<InlineText>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if !matches!(primitive, Value::Symbol(_)) {
            budget.charge(host, Resource::Fuel, 1)?;
        }
        let value = match PrimitiveKey::new(primitive)? {
            PrimitiveKey::Stored(PropertyKey::Symbol(id)) => {
                budget.check(host)?;
                heap.symbol(id)?;
                return Ok(Self::Existing(PropertyKey::Symbol(id)));
            }
            PrimitiveKey::Stored(PropertyKey::String(id)) => {
                heap.string(id)?;
                return Ok(Self::Existing(PropertyKey::String(id)));
            }
            PrimitiveKey::Inline(value) => value,
        };
        let units = text.insert(value.spell()?).units()?;
        Ok(match heap.find(host, budget, units)? {
            Some(id) => Self::Existing(PropertyKey::String(id)),
            None => Self::Unstored(units),
        })
    }

    pub async fn retain<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<PropertyKey, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Existing(key) => Ok(key),
            Self::Unstored(units) => {
                pin!(heap.reserve(host, budget, 1, units.len())).await?;
                Ok(PropertyKey::String(heap.intern(host, budget, units)?))
            }
        }
    }
}

/// Convert a primitive to an interned guest string.
pub async fn to_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<Option<StringId>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Some(text) = Text::new(value)? else {
        return Ok(None);
    };
    if let Text::Inline(InlineText { len, .. }) = text {
        pin!(heap.reserve(host, budget, 1, len)).await?;
    }
    Ok(Some(text.intern(host, budget, heap)?))
}

/// Intern ASCII produced by a builtin, including numeric spellings longer
/// than the shortest decimal form.
pub async fn ascii_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    text: &[u8],
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, text.len())).await?;
    heap.create_string(host, budget, text.len(), |_, dest, budget| {
        for (unit, &byte) in dest.iter_mut().zip(text) {
            budget.charge(host, Resource::Fuel, 1)?;
            if !byte.is_ascii() {
                return Err(Fault::InvalidState);
            }
            *unit = u16::from(byte);
        }
        Ok(text.len())
    })
}

/// Symbols retain their identity as property keys.
pub async fn to_property_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<PropertyKey, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Symbol(id) = value {
        budget.check(host)?;
        heap.symbol(id)?;
        return Ok(PropertyKey::Symbol(id));
    }
    let id = pin!(to_string(host, budget, heap, value))
        .await?
        .ok_or(Fault::InvalidState)?;
    Ok(PropertyKey::String(id))
}

pub fn to_number<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<f64>, Fault<H::Error>>
where
    H: HeapHost,
{
    to_number_in(host, budget, heap.strings()?, value)
}

/// Also usable inside a heap string writer while the output is unpublished.
pub fn to_number_in<H>(
    host: &H,
    budget: &mut Budget,
    strings: Strings<'_>,
    value: Value,
) -> Result<Option<f64>, Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    let number = match value {
        Value::String(id) => {
            let units = strings.get(id).ok_or(Fault::InvalidState)?;
            jillclimb_number_parse::string_to_number(units, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
        }
        Value::Symbol(_) | Value::BigInt(_) => return Ok(None),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Object(_) => jillclimb_immediate::to_number(value)?,
    };
    Ok(Some(number))
}

pub fn to_boolean<H>(heap: &Heap<H>, value: Value) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    match value {
        Value::String(id) => Ok(!heap.string(id)?.is_empty()),
        Value::BigInt(id) => Ok(id != BigIntId::new(0)),
        Value::Object(id) => Ok(!heap.kind(id)?.is_html_dda()),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Symbol(_) => jillclimb_immediate::to_boolean(value),
    }
}

/// Compare strings in UTF-16 code-unit order, charging each position examined.
pub fn compare_strings<H>(
    host: &H,
    budget: &mut Budget,
    left: &[u16],
    right: &[u16],
) -> Result<Ordering, Fault<H::Error>>
where
    H: Host,
{
    budget.check(host)?;
    for (a, b) in left.iter().zip(right) {
        budget.charge(host, Resource::Fuel, 1)?;
        if a != b {
            return Ok(a.cmp(b));
        }
    }
    Ok(left.len().cmp(&right.len()))
}
