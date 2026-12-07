//! ECMAScript primitive conversions. `Ok(None)` requests a guest
//! `TypeError`. A `Fault` always terminates the operation.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{BigIntId, PropertyKey, StringId, Value};

// The longest decimal spelling of a Number includes a sign, "0.",
// five leading zeroes and at most 17 significant digits.
const INLINE: usize = 25;

/// A primitive spelling that survives heap growth without borrowing or
/// allocating guest storage. Callers meter each conversion and output copy.
#[derive(Clone, Copy, Debug)]
pub struct Text(Spelling);

impl Text {
    /// Maximum number of UTF-16 units in an inline primitive spelling.
    /// Stored strings and nonzero `BigInt` values have no such bound.
    pub const INLINE_UNITS: usize = INLINE;

    pub fn new<E>(value: Value) -> Result<Option<Self>, Fault<E>> {
        let number;
        let ascii: &[u8] = match value {
            Value::String(id) => return Ok(Some(Self(Spelling::Stored(id)))),
            Value::Undefined => b"undefined",
            Value::Null => b"null",
            Value::Boolean(true) => b"true",
            Value::Boolean(false) => b"false",
            Value::Number(value) => {
                number = jillclimb_number::decimal(value).map_err(|_| Fault::InvalidState)?;
                number.as_bytes()
            }
            Value::Symbol(_) => return Ok(None),
            Value::BigInt(id) if id == BigIntId::new(0) => b"0",
            // TODO(anp) Resume object coercion and format nonzero BigInts
            // through the VM before requesting their primitive spelling.
            Value::Object(_) | Value::BigInt(_) => return Err(Fault::Unsupported),
        };
        let mut units = [0; INLINE];
        let len = ascii.len();
        let dest = units.get_mut(..len).ok_or(Fault::InvalidState)?;
        for (unit, &byte) in dest.iter_mut().zip(ascii) {
            *unit = u16::from(byte);
        }
        Ok(Some(Self(Spelling::Inline { units, len })))
    }

    /// The observable conversion already completed. A Symbol here would
    /// violate that precondition and cannot request a guest `TypeError`.
    pub fn converted<E>(value: Value) -> Result<Self, Fault<E>> {
        Self::new(value)?.ok_or(Fault::InvalidState)
    }

    pub fn units<'a, E>(&'a self, strings: Strings<'a>) -> Result<&'a [u16], Fault<E>> {
        match &self.0 {
            Spelling::Stored(id) => strings.get(*id),
            Spelling::Inline { units, len } => units.get(..*len),
        }
        .ok_or(Fault::InvalidState)
    }

    /// Inline primitive spellings can be borrowed across heap growth.
    /// A stored string must instead be resolved by its realm-local handle.
    pub fn inline(&self) -> Option<&[u16]> {
        match &self.0 {
            Spelling::Inline { units, len } => units.get(..*len),
            Spelling::Stored(_) => None,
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
        match &self.0 {
            Spelling::Stored(id) => {
                budget.check(host)?;
                heap.string(*id)?;
                Ok(*id)
            }
            Spelling::Inline { units, len } => {
                heap.intern(host, budget, units.get(..*len).ok_or(Fault::InvalidState)?)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Spelling {
    Stored(StringId),
    Inline { units: [u16; INLINE], len: usize },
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
        text: &'a mut Option<Text>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Symbol(id) = primitive {
            budget.check(host)?;
            heap.symbol(id)?;
            return Ok(Self::Existing(PropertyKey::Symbol(id)));
        }
        budget.charge(host, Resource::Fuel, 1)?;
        if let Value::String(id) = primitive {
            heap.string(id)?;
            return Ok(Self::Existing(PropertyKey::String(id)));
        }
        let spelling = text.insert(Text::new(primitive)?.ok_or(Fault::InvalidState)?);
        let units = spelling.inline().ok_or(Fault::InvalidState)?;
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
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(text) = Text::new(value)? else {
        return Ok(None);
    };
    if let Spelling::Inline { len, .. } = text.0 {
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
