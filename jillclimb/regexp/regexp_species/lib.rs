//! Matcher construction for the `matchAll` and split symbol methods.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_string;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Resource};
use property::Kind;
use regexp_host::PatternHost;
use regexp_index::Modes;
use regexp_instance::{constructor, get_flags, read};
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Debug)]
pub enum Constructed {
    /// A new matcher and the iteration modes of the original flags string.
    Matcher(ObjectId, Modes),
    Abrupt(BuiltinStep),
}

/// `SpeciesConstructor` precedes the observable flags read. Splitting adds
/// the sticky flag without altering the receiver or its original flags.
pub async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    force_sticky: bool,
) -> Result<Constructed, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(target) = species(host, budget, heap, receiver)? else {
        return Ok(Constructed::Abrupt(TYPE_ERROR));
    };
    let result = pin!(get_flags(host, budget, heap, receiver)).await?;
    let BuiltinStep::Return(raw) = result else {
        return Ok(Constructed::Abrupt(result));
    };
    let Some(mut flags) = pin!(to_string(host, budget, heap, raw)).await? else {
        return Ok(Constructed::Abrupt(TYPE_ERROR));
    };
    let modes = Modes::scan(host, budget, heap.string(flags)?)?;
    if force_sticky && !modes.sticky {
        flags = pin!(with_sticky(host, budget, heap, flags)).await?;
    }
    // TODO(anp) invoke other constructors through the VM's guest call path.
    if !matches!(
        heap.kind(target)?,
        ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor))
    ) {
        return Err(Fault::Unsupported);
    }
    let args = [Value::Object(receiver), Value::String(flags)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &args,
    };
    match pin!(constructor(host, budget, heap, call)).await? {
        BuiltinStep::Return(Value::Object(matcher)) => Ok(Constructed::Matcher(matcher, modes)),
        BuiltinStep::Return(_) => Err(Fault::InvalidState),
        abrupt @ (BuiltinStep::Error(_) | BuiltinStep::Throw(_)) => Ok(Constructed::Abrupt(abrupt)),
    }
}

pub fn species<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let default = heap.intrinsic(Intrinsic::RegExp)?;
    let value = read(host, budget, heap, receiver, &b"constructor".map(u16::from))?;
    if matches!(value, Value::Undefined) {
        return Ok(Some(default));
    }
    let Value::Object(ctor) = value else {
        return Ok(None);
    };
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species)?);
    let Some(descriptor) = heap.lookup(host, budget, ctor, key)? else {
        return Ok(Some(default));
    };
    let target = match descriptor.kind {
        Kind::Data { value, .. } => value,
        Kind::Accessor { get: None, .. } => Value::Undefined,
        Kind::Accessor {
            get: Some(getter), ..
        } => {
            // TODO(anp) resume after arbitrary species getters.
            if !matches!(
                heap.kind(getter)?,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Species))
            ) {
                return Err(Fault::Unsupported);
            }
            Value::Object(ctor)
        }
    };
    if matches!(target, Value::Undefined | Value::Null) {
        return Ok(Some(default));
    }
    let Value::Object(id) = target else {
        return Ok(None);
    };
    let kind = heap.kind(id)?;
    if let ObjectKind::Builtin(method) = kind {
        return Ok(method.is_constructor().then_some(id));
    }
    if kind.is_callable() {
        return Err(Fault::Unsupported);
    }
    Ok(None)
}

pub async fn with_sticky<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    flags: StringId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let len = heap
        .string(flags)?
        .len()
        .checked_add(1)
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    heap.create_string(host, budget, len, |strings, output, budget| {
        let input = strings.get(flags).ok_or(Fault::InvalidState)?;
        let (last, rest) = output.split_last_mut().ok_or(Fault::Capacity)?;
        if rest.len() != input.len() {
            return Err(Fault::InvalidState);
        }
        for (slot, &unit) in rest.iter_mut().zip(input) {
            budget.charge(host, Resource::Fuel, 1)?;
            *slot = unit;
        }
        *last = u16::from(b'y');
        Ok(len)
    })
}
