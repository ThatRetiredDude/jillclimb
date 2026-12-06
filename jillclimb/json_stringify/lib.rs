//! ECMA-262 JSON serialization. Size and write the same text with a fallible
//! sink. The second pass reads only immutable values and cannot run guest code.

#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use property::Kind;
use value::{ObjectId, PropertyKey, StringId, Value};

#[derive(Clone, Copy)]
enum Scalar {
    Null,
    Boolean(bool),
    Number(f64),
    String(StringId),
    Raw(StringId),
}

impl Scalar {
    fn write<'a, E>(
        self,
        string: impl Fn(StringId) -> Result<&'a [u16], Fault<E>>,
        mut put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let decimal;
        let bytes: &[u8] = match self {
            Self::Null => b"null",
            Self::Boolean(true) => b"true",
            Self::Boolean(false) => b"false",
            Self::Number(number) => {
                decimal = number::decimal(number).map_err(|_| Fault::InvalidState)?;
                decimal.as_bytes()
            }
            Self::String(id) => return json::quote(string(id)?, put),
            Self::Raw(id) => {
                for &unit in string(id)? {
                    put(unit)?;
                }
                return Ok(());
            }
        };
        for &byte in bytes {
            put(u16::from(byte))?;
        }
        Ok(())
    }
}

enum Item {
    Scalar(Scalar),
    Omit,
    TypeError,
}

pub async fn stringify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    // TODO(anp) Replacer functions and coercions require resumable guest calls.
    if let Value::Object(replacer) = call.arg(1) {
        let kind = heap.kind(replacer)?;
        if kind.is_callable() || matches!(kind, ObjectKind::Array { .. }) {
            return Err(Fault::Unsupported);
        }
    }
    if let Value::Object(space) = call.arg(2)
        && matches!(
            heap.kind(space)?,
            ObjectKind::Number(_) | ObjectKind::String(_)
        )
    {
        return Err(Fault::Unsupported);
    }
    let scalar = match classify(host, budget, heap, call.arg(0))? {
        Item::Omit => return Ok(BuiltinStep::Return(Value::Undefined)),
        Item::TypeError => return Ok(BuiltinStep::Error(ErrorKind::Type)),
        Item::Scalar(scalar) => scalar,
    };
    let len = render(host, budget, scalar, |id| heap.string(id), None)?;
    heap.reserve(host, budget, 1, len).await?;
    let result = heap.create_string(host, budget, len, |strings, output, budget| {
        render(
            host,
            budget,
            scalar,
            |id| strings.get(id).ok_or(Fault::InvalidState),
            Some(output),
        )
    })?;
    Ok(BuiltinStep::Return(Value::String(result)))
}

fn render<'a, H>(
    host: &H,
    budget: &mut Budget,
    scalar: Scalar,
    string: impl Fn(StringId) -> Result<&'a [u16], Fault<H::Error>>,
    mut output: Option<&mut [u16]>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut written = 0usize;
    scalar.write(string, |unit| {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(ref mut output) = output {
            *output.get_mut(written).ok_or(Fault::Capacity)? = unit;
        }
        written = written.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    })?;
    Ok(written)
}

fn classify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Item, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let scalar = match value {
        Value::Undefined | Value::Symbol(_) => return Ok(Item::Omit),
        Value::Boolean(boolean) => Scalar::Boolean(boolean),
        Value::Number(number) if number.is_finite() => Scalar::Number(number),
        Value::Null | Value::Number(_) => Scalar::Null,
        Value::String(id) => Scalar::String(id),
        Value::BigInt(_) => {
            check_hook(
                host,
                budget,
                heap,
                heap.intrinsic(Intrinsic::BigIntPrototype)?,
            )?;
            return Ok(Item::TypeError);
        }
        Value::Object(object) => {
            check_hook(host, budget, heap, object)?;
            let kind = heap.kind(object)?;
            if kind.is_callable() {
                return Ok(Item::Omit);
            }
            if let ObjectKind::Boolean(boolean) = kind {
                Scalar::Boolean(boolean)
            } else if matches!(kind, ObjectKind::BigInt(_)) {
                return Ok(Item::TypeError);
            } else if matches!(kind, ObjectKind::RawJson) {
                let key = heap
                    .find(host, budget, &(*b"rawJSON").map(u16::from))?
                    .ok_or(Fault::InvalidState)?;
                let Value::String(text) = get(host, budget, heap, object, key)? else {
                    return Err(Fault::InvalidState);
                };
                Scalar::Raw(text)
            } else {
                // TODO(anp) Serialize remaining objects using an explicit walk stack.
                return Err(Fault::Unsupported);
            }
        }
    };
    Ok(Item::Scalar(scalar))
}

fn check_hook<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    // TODO(anp) Schedule a callable toJSON before invoking a replacer.
    if let Some(key) = heap.find(host, budget, &(*b"toJSON").map(u16::from))?
        && let Value::Object(method) = get(host, budget, heap, object, key)?
        && heap.kind(method)?.is_callable()
    {
        return Err(Fault::Unsupported);
    }
    Ok(())
}

fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: StringId,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(descriptor) = heap.lookup(host, budget, object, PropertyKey::String(key))? else {
        return Ok(Value::Undefined);
    };
    match descriptor.kind {
        Kind::Data { value, .. } => Ok(value),
        Kind::Accessor { get: None, .. } => Ok(Value::Undefined),
        Kind::Accessor { get: Some(_), .. } => Err(Fault::Unsupported),
    }
}
