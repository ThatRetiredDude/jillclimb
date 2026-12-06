//! Construction and internal slots of ECMAScript regular expressions.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_boolean;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault};
use regexp_get::{data, immediate};
use regexp_host::PatternHost;
use regexp_slots::Target;
use regexp_steps::Op;
use to_object::get_prototype_from_constructor;
use value::{ObjectId, PropertyKey, StringId, Value};

pub use regexp_get::{get_flags, read};
pub use regexp_slots::{LastIndex, PatternSource, create, fault};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

pub async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    let pattern = call.arg(0);
    let mut source = pattern;
    let mut flags = call.arg(1);
    if let Value::Object(id) = pattern {
        let regexp = is_regexp(host, budget, heap, id)?;
        if regexp && call.new_target.is_none() && matches!(flags, Value::Undefined) {
            let ctor = read(host, budget, heap, id, &b"constructor".map(u16::from))?;
            if ctor.same_value(Value::Object(heap.intrinsic(Intrinsic::RegExp)?)) {
                return Ok(BuiltinStep::Return(pattern));
            }
        }
        let (text, original) = object_source(host, budget, heap, id, regexp)?;
        source = text;
        if matches!(flags, Value::Undefined) {
            if let Some(original) = original {
                flags = Value::String(original);
            } else if regexp {
                flags = read(host, budget, heap, id, &b"flags".map(u16::from))?;
            }
        }
    }
    let prototype = if let Some(target) = call.new_target {
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::RegExpPrototype)?
    } else {
        heap.intrinsic(Intrinsic::RegExpPrototype)?
    };
    Target::Fresh(prototype)
        .initialize(host, budget, heap, provided(source), provided(flags))
        .await
}

/// Resolve intrinsic construction with an explicit flags argument. Native
/// split can keep an inaccessible matcher's slots in temporary storage.
/// Even a branded receiver must observe the match symbol and new prototype.
pub fn clone_arguments<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    target: ObjectId,
) -> Result<(ObjectId, Value), Fault<H::Error>>
where
    H: HeapHost,
{
    let regexp = is_regexp(host, budget, heap, receiver)?;
    let (source, _) = object_source(host, budget, heap, receiver, regexp)?;
    let prototype =
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::RegExpPrototype)?;
    Ok((prototype, source))
}

fn object_source<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
    regexp: bool,
) -> Result<(Value, Option<StringId>), Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::RegExp { source, flags } = heap.kind(id)? {
        return Ok((Value::String(source), Some(flags)));
    }
    let source = if regexp {
        read(host, budget, heap, id, &b"source".map(u16::from))?
    } else {
        Value::Object(id)
    };
    Ok((source, None))
}

pub async fn compile<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if !matches!(heap.kind(receiver)?, ObjectKind::RegExp { .. }) {
        return Ok(TYPE_ERROR);
    }
    let mut source = call.arg(0);
    let mut flags = call.arg(1);
    if let Value::Object(id) = source
        && let ObjectKind::RegExp {
            source: original_source,
            flags: original_flags,
        } = heap.kind(id)?
    {
        if !matches!(flags, Value::Undefined) {
            return Ok(TYPE_ERROR);
        }
        source = Value::String(original_source);
        flags = Value::String(original_flags);
    }
    Target::Recompile(receiver)
        .initialize(host, budget, heap, provided(source), provided(flags))
        .await
}

/// Strictly assign +0 to a possibly inherited or absent `lastIndex`.
/// Even on an ordinary object a symbol method can perform this write
/// before `RegExpExec` throws for missing internal slots.
pub async fn reset<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(regexp_steps::begin(
        host,
        budget,
        heap,
        Op::SetIndex(id, Value::Number(0.0))
    ))
    .await?;
    match immediate(step)? {
        BuiltinStep::Return(Value::Undefined) => Ok(true),
        BuiltinStep::Error(ErrorKind::Type) => Ok(false),
        BuiltinStep::Return(_) | BuiltinStep::Error(_) | BuiltinStep::Throw(_) => {
            Err(Fault::InvalidState)
        }
    }
}

pub fn is_regexp<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?);
    let matcher = data(heap.lookup(host, budget, id, key)?)?;
    if matches!(matcher, Value::Undefined) {
        return Ok(matches!(heap.kind(id)?, ObjectKind::RegExp { .. }));
    }
    to_boolean(heap, matcher)
}

const fn provided(value: Value) -> Option<Value> {
    if matches!(value, Value::Undefined) {
        None
    } else {
        Some(value)
    }
}
