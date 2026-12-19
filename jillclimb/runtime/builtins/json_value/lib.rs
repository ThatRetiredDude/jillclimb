//! ECMA-262 `SerializeJSONProperty`. Accessors, `toJSON`, the replacer
//! and observable wrapper conversions run before container cycle checks.
#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_json_output::{Key, Member, Scalar, Walk};
use jillclimb_json_work::{Context, JsonHost, SavedWalk, Work};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, StringId, Value};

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
pub struct Resume(Phase, SavedWalk);

impl Resume {
    pub const fn saved(self) -> SavedWalk {
        self.1
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Read,
    Hook,
    Method(Value),
    Replace,
    Unbox,
    Convert(Hint, Option<jillclimb_primitive::Resume>),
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
        budget.charge_fuel(host, 1).await?;
        phase = match phase {
            Phase::Read => {
                let step = pin!(walk.member.read(host, budget, heap)).await?;
                let CallStep::Complete(BuiltinStep::Return(v)) = step else {
                    let saved = pin!(work.save_walk(host, budget, walk)).await?;
                    return Ok(Step::Invoke(
                        step.map_resume(|()| Resume(Phase::Hook, saved)),
                    ));
                };
                value = v;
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
                    let step = pin!(jillclimb_proxy_trap::read_named_as(
                        host,
                        budget,
                        heap,
                        object,
                        &b"toJSON".map(u16::from),
                        value
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(method)) = step else {
                        let saved = pin!(work.save_walk(host, budget, walk)).await?;
                        return Ok(Step::Invoke(step.map_resume(|()| Resume(next, saved))));
                    };
                    value = method;
                    next
                } else {
                    Phase::Replace
                }
            }
            Phase::Method(original) => {
                if let Value::Object(callee) = value
                    && heap.kind(callee)?.is_callable()
                {
                    let saved = pin!(work.save_walk(host, budget, walk)).await?;
                    let key = pin!(name(host, budget, heap, walk.member)).await?;
                    return Ok(invoke(
                        callee,
                        original,
                        Arguments::One(Value::String(key)),
                        Resume(Phase::Replace, saved),
                    ));
                }
                value = original;
                Phase::Replace
            }
            Phase::Replace => {
                if let Some(callee) = walk.options.function() {
                    let saved = pin!(work.save_walk(host, budget, walk)).await?;
                    let (holder, key) = pin!(receiver(host, budget, heap, walk.member)).await?;
                    return Ok(invoke(
                        callee,
                        Value::Object(holder),
                        Arguments::Two([Value::String(key), value]),
                        Resume(Phase::Unbox, saved),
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
                let saved = pin!(work.save_walk(host, budget, walk)).await?;
                return pin!(unbox(
                    context,
                    budget,
                    heap,
                    work,
                    (hint, input),
                    saved,
                    value
                ))
                .await;
            }
        };
    }
}

async fn unbox<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    (hint, input): (Hint, Option<jillclimb_primitive::Resume>),
    saved: SavedWalk,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let step = if let Some(input) = input {
        pin!(jillclimb_primitive::resume(
            host,
            budget,
            heap,
            input,
            Ok(value)
        ))
        .await?
    } else {
        pin!(jillclimb_primitive::begin(host, budget, heap, value, hint)).await?
    };
    let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
        return Ok(Step::Invoke(step.map_resume(|next| {
            Resume(Phase::Convert(hint, Some(next)), saved)
        })));
    };
    work.pop_walk(saved)?;
    if hint == Hint::String {
        let text = pin!(context.spelling(budget, heap, primitive)).await?;
        let Some(text) = Key::new(host, budget, heap, text)? else {
            return Ok(TYPE_ERROR);
        };
        return Ok(Step::Emit(Item::Scalar(Scalar::String(text))));
    }
    let Some(n) = jillclimb_coerce::to_number(host, budget, heap, primitive)? else {
        return Ok(TYPE_ERROR);
    };
    classify(host, budget, heap, Value::Number(n))
}

const fn invoke(callee: ObjectId, receiver: Value, args: Arguments, resume: Resume) -> Step {
    Step::Invoke(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    })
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
        Member::Property(_, Key::Name(id), _) => Ok(id),
        Member::Property(_, Key::Inline(value), _) => {
            budget.charge_fuel(host, 1).await?;
            let text = value.spell()?;
            let units = text.units()?;
            pin!(heap.reserve(host, budget, 1, units.len())).await?;
            heap.intern(host, budget, units)
        }
        Member::Element(_, index) => {
            pin!(jillclimb_array_like::index_key(host, budget, heap, index)).await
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
            let pair = jillclimb_json_work::holder(host, budget, &mut batch, original)?;
            budget.check(host)?;
            batch.commit();
            Ok(pair)
        }
        Member::Element(id, _) | Member::Property(id, _, _) => {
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
        Value::Number(n) => Scalar::number(n),
        Value::Null => Scalar::Null,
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
                    jillclimb_access::named(host, budget, heap, id, &b"rawJSON".map(u16::from))?
                else {
                    return Err(Fault::InvalidState);
                };
                Scalar::Raw(heap.strings()?.raw_json(text).ok_or(Fault::InvalidState)?)
            } else {
                return Ok(Step::Emit(Item::Object(id)));
            }
        }
    };
    Ok(Step::Emit(Item::Scalar(scalar)))
}
