//! The intrinsic Object.prototype.toString operation. A getter can
//! observe the boxed receiver. Data properties do not retain a box.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::Return;
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Select the fallback tag before consulting the user-defined tag.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<&'static str>);

impl Resume {
    pub const fn owner(&self) -> PendingGetter<()> {
        self.0.owner()
    }
}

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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let tag = match receiver {
        Value::Undefined => Tag::Format(Value::Undefined, "[object Undefined]"),
        Value::Null => Tag::Format(Value::Undefined, "[object Null]"),
        Value::Object(id) => lookup(host, budget, &mut heap.batch(), id)?,
        Value::Boolean(_)
        | Value::String(_)
        | Value::Number(_)
        | Value::Symbol(_)
        | Value::BigInt(_) => {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let object =
                to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
            lookup(host, budget, &mut batch, object)?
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
    let fallback = next.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(BuiltinStep::Throw(value)));
    }
    pin!(tag_string(host, budget, heap, value, fallback)).await
}

fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Batch<'_, H>,
    object: ObjectId,
) -> Result<Tag, Fault<H::Error>>
where
    H: HeapHost,
{
    let receiver = Value::Object(object);
    let fallback = match jillclimb_array_like::is_array(host, budget, heap, receiver)? {
        None => {
            budget.check(host)?;
            return Ok(Tag::Invoke(Complete(BuiltinStep::Error(ErrorKind::Type))));
        }
        Some(true) => "[object Array]",
        Some(false) => builtin_tag(heap.kind(object)?),
    };
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag)?);
    let step = jillclimb_proxy_trap::read_key(host, budget, heap, object, key, receiver)?;
    if let Complete(result) = step {
        budget.check(host)?;
        return Ok(match result {
            Return(value) => Tag::Format(value, fallback),
            BuiltinStep::Throw(_) | BuiltinStep::Error(_) => Tag::Invoke(Complete(result)),
        });
    }
    let next = Resume(heap.publish_getter(host, budget, fallback)?);
    Ok(Tag::Invoke(step.map_resume(|()| next)))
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
    let id = heap.create_exact_string(host, budget, count, |strings, output, budget| {
        let text = strings.get(tag).ok_or(Fault::InvalidState)?;
        for unit in "[object "
            .encode_utf16()
            .chain(text.iter().copied())
            .chain("]".encode_utf16())
        {
            budget.charge(host, Resource::Fuel, 1)?;
            output.push(unit).map_err(Fault::widen)?;
        }
        Ok(())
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
