//! Read locale lists in ECMA-402 order, including inherited indices.

#![forbid(unsafe_code)]
#![no_std]

use access::Get;
use call::ErrorKind;
use coerce::{Text, to_number};
use heap::{Heap, HeapHost, index_units};
use language_tag::LanguageTag;
use length::Length;
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use value::{ObjectId, PropertyKey, StringId, Value};

// The largest array-like index, 2^53 - 2, has 16 decimal digits.
const INDEX_UNITS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Matcher {
    BestFit,
    Lookup,
}

#[derive(Clone, Copy)]
enum List {
    Empty,
    Single(StringId),
    Indexed { object: ObjectId, length: usize },
}

impl List {
    async fn open<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        locales: Value,
    ) -> Result<Result<Self, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if matches!(locales, Value::Undefined) {
            return Ok(Ok(Self::Empty));
        }
        if let Value::String(tag) = locales {
            return Ok(Ok(Self::Single(tag)));
        }
        let Some(object) = to_object(host, budget, heap, locales).await? else {
            return Ok(Err(ErrorKind::Type));
        };
        let value = get(host, budget, heap, object, "length").await?;
        let Some(number) = to_number(host, budget, heap, value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let length = Length::from_number(number).get();
        if length == 0 {
            return Ok(Ok(Self::Empty));
        }
        heap.reserve(host, budget, 1, INDEX_UNITS).await?;
        Ok(Ok(Self::Indexed { object, length }))
    }

    const fn len(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Indexed { length, .. } => length,
        }
    }

    fn at<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        index: usize,
    ) -> Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = match self {
            Self::Empty => return Err(Fault::InvalidState),
            Self::Single(tag) => return recognize(host, budget, heap, tag),
            Self::Indexed { object, .. } => object,
        };
        // Reuse the same space for missing index names. Existing properties
        // already reference interned names. No guest code runs in this batch.
        let mut digits = [0; 20];
        let text = index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let mut scratch = heap.batch();
        let key = scratch.intern(host, budget, text)?;
        let Some(element) = lookup(host, budget, &scratch, object, key)? else {
            return Ok(Ok(None));
        };
        // TODO(anp) resume object-valued locale coercion in a guest frame.
        if matches!(element, Value::Object(_)) {
            return Err(Fault::Unsupported);
        }
        let Value::String(tag) = element else {
            return Ok(Err(ErrorKind::Type));
        };
        let locale = recognize(host, budget, &scratch, tag)?;
        // Any newly interned index name begins with a digit and cannot
        // itself be a valid tag. Guard the returned handle after rollback.
        drop(scratch);
        if let Ok(Some(id)) = locale {
            heap.string(id)?;
        }
        Ok(locale)
    }
}

/// Return the first requested locale only after checking every list entry.
/// The tag retains the caller's spelling. No system locale is consulted.
pub async fn first<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
) -> Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = match List::open(host, budget, heap, locales).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(error)),
    };
    let mut first = None;
    for index in 0..list.len() {
        match list.at(host, budget, heap, index)? {
            Ok(tag) => first = first.or(tag),
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(first))
}

/// Read the case-sensitive locale matcher, defaulting to best fit.
pub fn matcher<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    options: ObjectId,
) -> Result<Result<Matcher, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let value = get_option(
        host,
        budget,
        heap,
        options,
        &b"localeMatcher".map(u16::from),
    )?;
    if matches!(value, Value::Undefined) {
        return Ok(Ok(Matcher::BestFit));
    }
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(text) = Text::new(value)? else {
        return Ok(Err(ErrorKind::Type));
    };
    let units = text.units(heap.strings()?)?;
    if units == b"lookup".map(u16::from) {
        Ok(Ok(Matcher::Lookup))
    } else if units == b"best fit".map(u16::from) {
        Ok(Ok(Matcher::BestFit))
    } else {
        Ok(Err(ErrorKind::Range))
    }
}

/// Look up an ordinary Intl option by its UTF-16 name. Ordinary
/// properties already have interned names. Use `get` for virtual
/// properties such as an array's length and a string wrapper's indices.
pub fn get_option<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    name: &[u16],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(Value::Object(object))?;
    let Some(key) = heap.find(host, budget, name)? else {
        return Ok(Value::Undefined);
    };
    Ok(lookup(host, budget, heap, object, key)?.unwrap_or(Value::Undefined))
}

/// Read a named property, including a virtual property with no interned name.
pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    name: &'static str,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.reserve(host, budget, 1, name.len()).await?;
    let mut scratch = heap.batch();
    let key = scratch.intern_str(host, budget, name)?;
    let value = lookup(host, budget, &scratch, object, key)?.unwrap_or(Value::Undefined);
    drop(scratch);
    heap.check_value(value)?;
    Ok(value)
}

fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: StringId,
) -> Result<Option<Value>, Fault<H::Error>>
where
    H: HeapHost,
{
    match access::lookup(host, budget, heap, object, PropertyKey::String(key))? {
        None => Ok(None),
        Some(Get::Value(value)) => Ok(Some(value)),
        // TODO(anp) resume the operation after invoking the getter in a guest frame.
        Some(Get::Getter(_)) => Err(Fault::Unsupported),
    }
}

fn recognize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    tag: StringId,
) -> Result<Result<Option<StringId>, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    if LanguageTag::parse(heap.string(tag)?, || budget.charge(host, Resource::Fuel, 1))?.is_none() {
        return Ok(Err(ErrorKind::Range));
    }
    Ok(Ok(Some(tag)))
}
