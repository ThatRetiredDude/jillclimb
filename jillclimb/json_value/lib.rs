//! ECMA-262 `SerializeJSONProperty`. Accessors, `toJSON`, the replacer
//! and observable wrapper conversions run before container cycle checks.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use json_output::{Key, Member, Scalar, Walk};
use json_work::{Context, Entry, JsonHost, Work};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Emit(Item),
    Invoke(CallStep<Resume>),
}

pub enum Item {
    Scalar(Scalar),
    Object(ObjectId),
    Omit,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Read,
    Hook,
    Method(Value),
    Replace,
    Unbox,
    Convert(Hint, Option<primitive::Resume>),
}

pub async fn process<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    walk: &Walk,
    pending: Option<(Resume, Result<Value, Value>)>,
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let (mut phase, mut value) = if let Some((resume, result)) = pending {
        match result {
            Ok(v) => {
                heap.check_value(v)?;
                (resume.0, v)
            }
            Err(v) => {
                heap.check_value(v)?;
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(v))));
            }
        }
    } else {
        (Phase::Read, Value::Undefined)
    };
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        phase = match phase {
            Phase::Read => {
                let (receiver, get) = pin!(read(host, budget, heap, walk.member)).await?;
                match get {
                    Get::Value(v) => value = v,
                    Get::Getter(callee) => {
                        pin!(save(host, budget, work, walk)).await?;
                        return Ok(invoke(callee, receiver, Arguments::None, Phase::Hook));
                    }
                }
                Phase::Hook
            }
            Phase::Hook => {
                let target = if let Value::Object(id) = value {
                    Some(id)
                } else if matches!(value, Value::BigInt(_)) {
                    Some(heap.intrinsic(Intrinsic::BigIntPrototype)?)
                } else {
                    None
                };
                if let Some(object) = target {
                    let next = Phase::Method(value);
                    let method =
                        access::named(host, budget, heap, object, &b"toJSON".map(u16::from))?;
                    match method {
                        Get::Value(v) => value = v,
                        Get::Getter(callee) => {
                            pin!(save(host, budget, work, walk)).await?;
                            return Ok(invoke(callee, value, Arguments::None, next));
                        }
                    }
                    next
                } else {
                    Phase::Replace
                }
            }
            Phase::Method(original) => {
                if let Value::Object(callee) = value
                    && heap.kind(callee)?.is_callable()
                {
                    pin!(save(host, budget, work, walk)).await?;
                    let key = pin!(name(host, budget, heap, walk.member)).await?;
                    return Ok(invoke(
                        callee,
                        original,
                        Arguments::One(Value::String(key)),
                        Phase::Replace,
                    ));
                }
                value = original;
                Phase::Replace
            }
            Phase::Replace => {
                if let Some(callee) = walk.options.replacer {
                    pin!(save(host, budget, work, walk)).await?;
                    let (holder, key) = pin!(receiver(host, budget, heap, walk.member)).await?;
                    return Ok(invoke(
                        callee,
                        Value::Object(holder),
                        Arguments::Two([Value::String(key), value]),
                        Phase::Unbox,
                    ));
                }
                Phase::Unbox
            }
            Phase::Unbox => {
                if let Value::Object(id) = value
                    && let Some(hint) = wrapper(heap.kind(id)?)
                {
                    Phase::Convert(hint, None)
                } else {
                    return classify(host, budget, heap, value);
                }
            }
            Phase::Convert(hint, input) => {
                pin!(save(host, budget, work, walk)).await?;
                let step = if let Some(input) = input {
                    pin!(primitive::resume(host, budget, heap, input, Ok(value))).await?
                } else {
                    pin!(primitive::begin(host, budget, heap, value, hint)).await?
                };
                let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                    return Ok(Step::Invoke(
                        step.map_resume(|next| Resume(Phase::Convert(hint, Some(next)))),
                    ));
                };
                work.pop_walk()?;
                if hint == Hint::String {
                    let text = pin!(context.spelling(budget, heap, primitive)).await?;
                    let Some(text) = Key::new(host, budget, heap, text)? else {
                        return Ok(TYPE_ERROR);
                    };
                    return Ok(Step::Emit(Item::Scalar(Scalar::String(text))));
                }
                let Some(n) = coerce::to_number(host, budget, heap, primitive)? else {
                    return Ok(TYPE_ERROR);
                };
                return classify(host, budget, heap, Value::Number(n));
            }
        };
    }
}

const fn invoke(callee: ObjectId, receiver: Value, args: Arguments, next: Phase) -> Step {
    Step::Invoke(CallStep::Call {
        callee,
        receiver,
        args,
        resume: Resume(next),
    })
}

/// Stage the continuation before publishing a name or wrapper to the guest.
async fn save<H>(
    host: &H,
    budget: &mut Budget,
    work: &mut Work<H>,
    walk: &Walk,
) -> Result<(), Fault<H::Error>>
where
    H: JsonHost,
{
    if !work.callbacks() {
        return Err(Fault::Unsupported);
    }
    pin!(work.push(host, budget, Entry::Walk(*walk))).await?;
    Ok(())
}

async fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    member: Member,
) -> Result<(Value, Get), Fault<H::Error>>
where
    H: HeapHost,
{
    match member {
        Member::Root(value) => Ok((Value::Undefined, Get::Value(value))),
        Member::Property(holder, key) => {
            Ok((Value::Object(holder), key.read(host, budget, heap, holder)?))
        }
        Member::Element(holder, index) => {
            let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
            let get = pin!(array_like::element_get(host, budget, heap, holder, index)).await?;
            Ok((
                Value::Object(holder),
                get.unwrap_or(Get::Value(Value::Undefined)),
            ))
        }
    }
}

async fn name<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    member: Member,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    match member {
        Member::Root(_) => {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            heap.intern_str(host, budget, "")
        }
        Member::Property(_, Key::Name(id)) => Ok(id),
        Member::Property(_, Key::Inline(value)) => {
            pin!(coerce::to_string(host, budget, heap, value))
                .await?
                .ok_or(Fault::InvalidState)
        }
        Member::Element(_, index) => {
            let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
            pin!(array_like::index_key(host, budget, heap, index)).await
        }
    }
}

/// Only a callable replacer can observe the root wrapper. Its empty-name
/// property always contains the input, even when `toJSON` replaced it.
async fn receiver<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    member: Member,
) -> Result<(ObjectId, StringId), Fault<H::Error>>
where
    H: HeapHost,
{
    match member {
        Member::Root(original) => {
            pin!(heap.reserve(host, budget, 3, 0)).await?;
            let mut batch = heap.batch();
            let pair = json_work::holder(host, budget, &mut batch, original)?;
            budget.check(host)?;
            batch.commit();
            Ok(pair)
        }
        Member::Element(id, _) | Member::Property(id, _) => {
            Ok((id, pin!(name(host, budget, heap, member)).await?))
        }
    }
}

const fn wrapper(kind: ObjectKind) -> Option<Hint> {
    if matches!(kind, ObjectKind::Number(_)) {
        Some(Hint::Number)
    } else if matches!(kind, ObjectKind::String(_)) {
        Some(Hint::String)
    } else {
        None
    }
}

/// A replacer result does not repeat `toJSON`. Boolean and `BigInt`
/// wrappers read their slots without invoking conversion hooks.
fn classify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let scalar = match value {
        Value::Undefined | Value::Symbol(_) => return Ok(Step::Emit(Item::Omit)),
        Value::Boolean(b) => Scalar::Boolean(b),
        Value::Number(n) if n.is_finite() => Scalar::Number(n),
        Value::Null | Value::Number(_) => Scalar::Null,
        Value::String(id) => Scalar::String(Key::Name(id)),
        Value::BigInt(_) => return Ok(TYPE_ERROR),
        Value::Object(id) => {
            let kind = heap.kind(id)?;
            if kind.is_callable() {
                return Ok(Step::Emit(Item::Omit));
            }
            if let ObjectKind::Boolean(b) = kind {
                Scalar::Boolean(b)
            } else if matches!(kind, ObjectKind::BigInt(_)) {
                return Ok(TYPE_ERROR);
            } else if matches!(kind, ObjectKind::RawJson) {
                let Get::Value(Value::String(text)) =
                    access::named(host, budget, heap, id, &b"rawJSON".map(u16::from))?
                else {
                    return Err(Fault::InvalidState);
                };
                Scalar::Raw(text)
            } else {
                return Ok(Step::Emit(Item::Object(id)));
            }
        }
    };
    Ok(Step::Emit(Item::Scalar(scalar)))
}
