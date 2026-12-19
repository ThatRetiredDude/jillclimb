//! `InstanceofOperator` and `Function.prototype[Symbol.hasInstance]`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Builtin, FunctionMethod};
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// The getter or method may mutate either object's prototype. Keep only
/// identities across a callback and read the prototype chain afterwards.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Method { target: ObjectId, value: Value },
    Prototype(ObjectId),
    Parent(ObjectId),
    Result,
}

#[derive(Clone, Copy)]
enum Check {
    Operator,
    Method(Value),
    Ordinary,
}

/// ECMA-262 `InstanceofOperator`. A custom method also works on a
/// non-callable object and receives the original left-hand operand.
pub async fn operator<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    constructor: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(target) = constructor else {
        return Ok(TYPE_ERROR);
    };
    pin!(check(host, budget, heap, target, value, Check::Operator)).await
}

/// ECMA-262 `OrdinaryHasInstance`, including its false result for
/// non-callable receivers. Do not consult the receiver's custom handler.
pub async fn ordinary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    constructor: Value,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(target) = constructor else {
        return Ok(boolean(false));
    };
    pin!(check(host, budget, heap, target, value, Check::Ordinary)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let phase = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    let input = match result {
        Ok(input) => input,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match phase {
        Phase::Method { target, value } => {
            pin!(check(
                host,
                budget,
                heap,
                target,
                value,
                Check::Method(input)
            ))
            .await
        }
        Phase::Prototype(object) => pin!(contains(host, budget, heap, object, input)).await,
        Phase::Parent(prototype) => {
            if let Value::Object(next) = input {
                if next == prototype {
                    Ok(boolean(true))
                } else {
                    pin!(contains(host, budget, heap, next, Value::Object(prototype))).await
                }
            } else if matches!(input, Value::Null) {
                Ok(boolean(false))
            } else {
                Err(Fault::InvalidState)
            }
        }
        Phase::Result => Ok(boolean(jillclimb_coerce::to_boolean(heap, input)?)),
    }
}

async fn check<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut target: ObjectId,
    value: Value,
    mut operation: Check,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut paths = heap.instance_path(host, budget)?;
    // OrdinaryHasInstance on a bound function delegates to the full
    // operator on its target, even when the instance is a primitive.
    loop {
        let handler = match operation {
            Check::Operator => {
                let (next, selected) = pin!(paths.method(target)).await?;
                paths = next;
                if let Some((key, selection)) = selected {
                    let step = jillclimb_proxy_trap::read_selected(
                        heap,
                        selection,
                        key,
                        Value::Object(target),
                    )?;
                    let CallStep::Complete(BuiltinStep::Return(method)) = step else {
                        drop(paths);
                        return step.try_map_resume(|()| {
                            heap.suspend_getter(Phase::Method { target, value })
                                .map(Resume)
                        });
                    };
                    Some(method)
                } else {
                    None
                }
            }
            Check::Method(method) => Some(method),
            Check::Ordinary => None,
        };
        let kind = heap.kind(target)?;
        if let Some(method) = handler {
            match method {
                Value::Null | Value::Undefined if kind.is_callable() => {}
                Value::Object(callee) => {
                    let callee_kind = heap.kind(callee)?;
                    if !callee_kind.is_callable() {
                        return Ok(TYPE_ERROR);
                    }
                    // A foreign intrinsic must enter its own realm so errors
                    // from OrdinaryHasInstance use that realm's prototypes.
                    if !matches!(
                        callee_kind,
                        ObjectKind::Builtin(Builtin::Function(FunctionMethod::HasInstance))
                    ) || heap.realm_of(callee)? != heap.realm()
                    {
                        drop(paths);
                        return Ok(CallStep::Call {
                            callee,
                            receiver: Value::Object(target),
                            args: Arguments::One(value),
                            resume: Resume(heap.suspend_getter(Phase::Result)?),
                        });
                    }
                }
                Value::Undefined
                | Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => return Ok(TYPE_ERROR),
            }
        }
        if !kind.is_callable() {
            return Ok(boolean(false));
        }
        let ObjectKind::BoundFunction { target: inner, .. } = kind else {
            break;
        };
        pin!(paths.delegate()).await?;
        if inner.index() >= target.index() {
            return Err(Fault::InvalidState);
        }
        target = inner;
        operation = Check::Operator;
    }
    let Value::Object(object) = value else {
        return Ok(boolean(false));
    };
    let Some((key, selection)) = pin!(paths.prototype(target)).await? else {
        return Ok(TYPE_ERROR);
    };
    let step = jillclimb_proxy_trap::read_selected(heap, selection, key, Value::Object(target))?;
    if let CallStep::Complete(BuiltinStep::Return(prototype)) = step {
        pin!(contains(host, budget, heap, object, prototype)).await
    } else {
        step.try_map_resume(|()| heap.suspend_getter(Phase::Prototype(object)).map(Resume))
    }
}

async fn contains<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut object: ObjectId,
    prototype: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(prototype) = prototype else {
        return Ok(TYPE_ERROR);
    };
    // Ordinary prototypes form an acyclic chain. Reset the structural
    // bound after each callback because guest code may mutate the chain.
    for _ in 0..heap.slot_count()? {
        budget.charge_fuel(host, 1).await?;
        if matches!(heap.kind(object)?, ObjectKind::Proxy { .. }) {
            let next = Resume(heap.suspend_getter(Phase::Parent(prototype))?);
            return jillclimb_proxy_trap::reflect(heap, object, Reflect::GetPrototypeOf, next);
        }
        let Some(next) = heap.prototype(object)? else {
            return Ok(boolean(false));
        };
        if next == prototype {
            return Ok(boolean(true));
        }
        object = next;
    }
    Err(Fault::InvalidState)
}

const fn boolean(value: bool) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(Value::Boolean(value)))
}
