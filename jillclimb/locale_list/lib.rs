//! Read locale lists in ECMA-402 order, including inherited indices.

#![forbid(unsafe_code)]
#![no_std]

use call::ErrorKind;
use coerce::{to_number, to_string};
use heap::{Heap, HeapHost};
use language_tag::LanguageTag;
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Kind;
use to_object::to_object;
use value::{ObjectId, PropertyKey, StringId, Value};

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
    budget.check(host)?;
    if matches!(locales, Value::Undefined) {
        return Ok(Ok(None));
    }
    if let Value::String(tag) = locales {
        return recognize(host, budget, heap, tag);
    }
    let Some(list) = to_object(host, budget, heap, locales).await? else {
        return Ok(Err(ErrorKind::Type));
    };
    let length = get(host, budget, heap, list, "length").await?;
    let Some(number) = to_number(host, budget, heap, length)? else {
        return Ok(Err(ErrorKind::Type));
    };
    let mut first = None;
    for index in 0..Length::from_number(number).get() {
        budget.charge(host, Resource::Fuel, 1)?;
        let number = Length::new(index).ok_or(Fault::Overflow)?.number();
        let key = to_string(host, budget, heap, Value::Number(number))
            .await?
            .ok_or(Fault::InvalidState)?;
        let Some(element) = lookup(host, budget, heap, list, key)? else {
            continue;
        };
        if !matches!(element, Value::String(_) | Value::Object(_)) {
            return Ok(Err(ErrorKind::Type));
        }
        let Some(tag) = to_string(host, budget, heap, element).await? else {
            return Ok(Err(ErrorKind::Type));
        };
        match recognize(host, budget, heap, tag)? {
            Ok(tag) => first = first.or(tag),
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(first))
}

/// Read an Intl option or other named data property.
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
    let key = heap.intern_str(host, budget, name)?;
    Ok(lookup(host, budget, heap, object, key)?.unwrap_or(Value::Undefined))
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
    let Some(descriptor) = heap.lookup(host, budget, object, PropertyKey::String(key))? else {
        return Ok(None);
    };
    match descriptor.kind {
        Kind::Data { value, .. } => Ok(Some(value)),
        Kind::Accessor { get: None, .. } => Ok(Some(Value::Undefined)),
        // TODO(anp) resume the operation after invoking the getter in a guest frame.
        Kind::Accessor { get: Some(_), .. } => Err(Fault::Unsupported),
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
