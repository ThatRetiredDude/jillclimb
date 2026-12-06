//! Iterator constructor, prototype accessors and synchronous consumers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use access_vm::Action;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, IteratorMethod, WellKnownSymbol};
use policy::{Budget, Fault, Resource};
use to_object::Prototype;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
const UNDEFINED: Step = Step::Complete(BuiltinStep::Return(Value::Undefined));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype,
    Write(access_vm::Resume),
    ReturnMethod(Value),
    Disposed,
    Visit(iterator_visit::Resume),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == IteratorMethod::Constructor {
        let Some(target) = call.new_target else {
            return Ok(TYPE_ERROR);
        };
        if target == heap.intrinsic(Intrinsic::Iterator)? {
            return Ok(TYPE_ERROR);
        }
        return match to_object::prototype(host, budget, heap, target, Intrinsic::IteratorPrototype)?
        {
            Prototype::Ready(prototype) => pin!(construct(host, budget, heap, prototype)).await,
            Prototype::Getter(callee) => {
                Ok(request(callee, Value::Object(target), Next::Prototype))
            }
        };
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if matches!(
        method,
        IteratorMethod::Every
            | IteratorMethod::Some
            | IteratorMethod::Find
            | IteratorMethod::ForEach
            | IteratorMethod::Reduce
            | IteratorMethod::Includes
    ) {
        let step = iterator_visit::begin(host, budget, heap, method, call)?;
        return Ok(step.map_resume(|r| Resume(Next::Visit(r))));
    }
    if method == IteratorMethod::Dispose {
        let receiver = call.receiver;
        let got = pin!(access::named_v(
            host,
            budget,
            heap,
            receiver,
            &b"return".map(u16::from)
        ))
        .await?;
        return match got {
            Some(Get::Value(method)) => dispose(heap, receiver, method),
            Some(Get::Getter(callee)) => {
                Ok(request(callee, receiver, Next::ReturnMethod(receiver)))
            }
            None => Ok(TYPE_ERROR),
        };
    }
    if matches!(
        method,
        IteratorMethod::SetConstructor | IteratorMethod::SetToStringTag
    ) {
        return pin!(set(host, budget, heap, method, call)).await;
    }
    let value = if method == IteratorMethod::GetConstructor {
        Value::Object(heap.intrinsic(Intrinsic::Iterator)?)
    } else if method == IteratorMethod::GetToStringTag {
        Value::String(pin!(coerce::ascii_string(host, budget, heap, b"Iterator")).await?)
    } else {
        // TODO(anp) Dispatch wrappers and lazy helpers when their slots land.
        return Err(Fault::Unsupported);
    };
    Ok(Step::Complete(BuiltinStep::Return(value)))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match next.0 {
        Next::Visit(next) => {
            let step = next.resume(host, budget, heap, result)?;
            Ok(step.map_resume(|r| Resume(Next::Visit(r))))
        }
        Next::Write(next) => {
            let step = pin!(access_vm::resume_resolved(host, budget, heap, next, result)).await?;
            Ok(written(step))
        }
        Next::ReturnMethod(receiver) => match result {
            Ok(method) => dispose(heap, receiver, method),
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
        Next::Disposed => match result {
            Ok(_) => Ok(UNDEFINED),
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
        Next::Prototype => match result {
            Ok(value) => {
                let prototype =
                    to_object::prototype_value(heap, value, Intrinsic::IteratorPrototype)?;
                pin!(construct(host, budget, heap, prototype)).await
            }
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
    }
}

const fn request(callee: ObjectId, receiver: Value, next: Next) -> Step {
    Step::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume: Resume(next),
    }
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    Ok(Step::Complete(BuiltinStep::Return(Value::Object(id))))
}

fn dispose<H>(heap: &Heap<H>, receiver: Value, method: Value) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(method, Value::Undefined | Value::Null) {
        return Ok(UNDEFINED);
    }
    if let Value::Object(callee) = method
        && heap.kind(callee)?.is_callable()
    {
        // Symbol.dispose ignores the return value, even a primitive.
        return Ok(request(callee, receiver, Next::Disposed));
    }
    Ok(TYPE_ERROR)
}

/// `SetterThatIgnoresPrototypeProperties` checks the receiver's own
/// descriptor first. Define a new property or perform a strict set.
async fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if id == heap.intrinsic(Intrinsic::IteratorPrototype)? {
        return Ok(TYPE_ERROR);
    }
    let key = if method == IteratorMethod::SetConstructor {
        PropertyKey::String(pin!(coerce::ascii_string(host, budget, heap, b"constructor")).await?)
    } else {
        PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag)?)
    };
    let value = call.arg(0);
    let action = if heap.own(host, budget, id, key)?.is_none() {
        Action::Define(value)
    } else {
        Action::Set {
            value,
            strict: true,
        }
    };
    let step = pin!(access_vm::resolved(
        host,
        budget,
        heap,
        call.receiver,
        key,
        action
    ))
    .await?;
    Ok(written(step))
}

fn written(step: CallStep<access_vm::Resume>) -> Step {
    if let CallStep::Complete(BuiltinStep::Return(_)) = step {
        UNDEFINED
    } else {
        step.map_resume(|r| Resume(Next::Write(r)))
    }
}
