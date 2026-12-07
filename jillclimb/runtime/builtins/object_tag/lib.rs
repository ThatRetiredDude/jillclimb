//! The intrinsic Object.prototype.toString operation. A getter can
//! observe the boxed receiver. Data properties do not retain a box.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::Return;
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Select the fallback tag before consulting the user-defined tag.
#[derive(Clone, Copy, Debug)]
pub struct Resume(&'static str);

enum Tag {
    Format(Value, &'static str),
    Invoke(CallStep<Resume>),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let tag = match receiver {
        Value::Undefined => Tag::Format(Value::Undefined, "[object Undefined]"),
        Value::Null => Tag::Format(Value::Undefined, "[object Null]"),
        Value::Object(id) => lookup(host, budget, heap, id)?,
        Value::Boolean(_)
        | Value::String(_)
        | Value::Number(_)
        | Value::Symbol(_)
        | Value::BigInt(_) => {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let object =
                to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
            let tag = lookup(host, budget, &batch, object)?;
            budget.check(host)?;
            if matches!(tag, Tag::Invoke(CallStep::Call { .. })) {
                batch.commit();
            }
            tag
        }
    };
    match tag {
        Tag::Format(value, fallback) => pin!(tag_string(host, budget, heap, value, fallback)).await,
        Tag::Invoke(step) => Ok(step),
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(BuiltinStep::Throw(value)));
    }
    pin!(tag_string(host, budget, heap, value, next.0)).await
}

fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<Tag, Fault<H::Error>>
where
    H: HeapHost,
{
    let receiver = Value::Object(object);
    let fallback = match jillclimb_array_like::is_array(host, budget, heap, receiver)? {
        None => return Ok(Tag::Invoke(Complete(BuiltinStep::Error(ErrorKind::Type)))),
        Some(true) => "[object Array]",
        Some(false) => builtin_tag(heap.kind(object)?),
    };
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag)?);
    let step = jillclimb_proxy_trap::read_key(host, budget, heap, object, key, receiver)?;
    if let Complete(Return(value)) = step {
        Ok(Tag::Format(value, fallback))
    } else {
        Ok(Tag::Invoke(step.map_resume(|()| Resume(fallback))))
    }
}

async fn tag_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    fallback: &'static str,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::String(tag) = value else {
        pin!(heap.reserve(host, budget, 1, fallback.len())).await?;
        return Ok(Complete(Return(Value::String(
            heap.intern_str(host, budget, fallback)?,
        ))));
    };
    let count = heap
        .string(tag)?
        .len()
        .checked_add("[object ]".len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, count)).await?;
    let id = heap.create_string(host, budget, count, |strings, output, budget| {
        let text = strings.get(tag).ok_or(Fault::InvalidState)?;
        let mut dest = output.iter_mut();
        for unit in "[object "
            .encode_utf16()
            .chain(text.iter().copied())
            .chain("]".encode_utf16())
        {
            budget.charge(host, Resource::Fuel, 1)?;
            *dest.next().ok_or(Fault::Capacity)? = unit;
        }
        if dest.next().is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(count)
    })?;
    Ok(Complete(Return(Value::String(id))))
}

const fn builtin_tag(kind: ObjectKind) -> &'static str {
    if kind.is_callable() {
        "[object Function]"
    } else if matches!(kind, ObjectKind::Arguments { .. }) {
        "[object Arguments]"
    } else if matches!(kind, ObjectKind::Boolean(_)) {
        "[object Boolean]"
    } else if matches!(kind, ObjectKind::Error) {
        "[object Error]"
    } else if matches!(kind, ObjectKind::Number(_)) {
        "[object Number]"
    } else if matches!(kind, ObjectKind::String(_)) {
        "[object String]"
    } else if matches!(kind, ObjectKind::Date(_)) {
        "[object Date]"
    } else if matches!(kind, ObjectKind::RegExp { .. }) {
        "[object RegExp]"
    } else {
        "[object Object]"
    }
}
