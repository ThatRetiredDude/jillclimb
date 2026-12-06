//! Iterator constructor, prototype accessors and synchronous consumers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use constructor_prototype::Step as Prototype;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, Intrinsic, IteratorMethod};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(ObjectId),
    Write(prototype_setter::Resume),
    Wrap(iterator_wrap::Resume),
    Visit(iterator_visit::Resume),
    Lazy(iterator_lazy::Resume),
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
        let step = pin!(constructor_prototype::begin(
            host,
            budget,
            heap,
            target,
            Intrinsic::IteratorPrototype
        ))
        .await?;
        return match step {
            Prototype::Ready(prototype) => pin!(construct(host, budget, heap, prototype)).await,
            Prototype::Invoke(step) => Ok(step.map_resume(|()| Resume(Next::Prototype(target)))),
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
    if matches!(
        method,
        IteratorMethod::Dispose
            | IteratorMethod::From
            | IteratorMethod::WrapNext
            | IteratorMethod::WrapReturn
    ) {
        let step = pin!(iterator_wrap::begin(host, budget, heap, method, call)).await?;
        return Ok(step.map_resume(|r| Resume(Next::Wrap(r))));
    }
    if matches!(
        method,
        IteratorMethod::Map
            | IteratorMethod::Filter
            | IteratorMethod::FlatMap
            | IteratorMethod::Take
            | IteratorMethod::Drop
            | IteratorMethod::HelperNext
            | IteratorMethod::HelperReturn
    ) {
        let step = pin!(iterator_lazy::begin(host, budget, heap, method, call)).await?;
        return Ok(step.map_resume(|r| Resume(Next::Lazy(r))));
    }
    if matches!(
        method,
        IteratorMethod::SetConstructor | IteratorMethod::SetToStringTag
    ) {
        let step = pin!(prototype_setter::begin(
            host,
            budget,
            heap,
            Builtin::Iterator(method),
            call
        ))
        .await?;
        return Ok(step.map_resume(|r| Resume(Next::Write(r))));
    }
    let value = if method == IteratorMethod::GetConstructor {
        Value::Object(heap.intrinsic(Intrinsic::Iterator)?)
    } else if method == IteratorMethod::GetToStringTag {
        Value::String(pin!(coerce::ascii_string(host, budget, heap, b"Iterator")).await?)
    } else {
        // Helpers that require frame registers are routed through builtin_work.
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
        Next::Lazy(next) => {
            let step = pin!(next.resume(host, budget, heap, result)).await?;
            Ok(step.map_resume(|r| Resume(Next::Lazy(r))))
        }
        Next::Visit(next) => {
            let step = next.resume(host, budget, heap, result)?;
            Ok(step.map_resume(|r| Resume(Next::Visit(r))))
        }
        Next::Write(next) => {
            let step = pin!(next.resume(host, budget, heap, result)).await?;
            Ok(step.map_resume(|r| Resume(Next::Write(r))))
        }
        Next::Wrap(next) => {
            let step = pin!(next.resume(host, budget, heap, result)).await?;
            Ok(step.map_resume(|r| Resume(Next::Wrap(r))))
        }
        Next::Prototype(target) => match result {
            Ok(value) => {
                let Some(prototype) = constructor_prototype::finish(
                    host,
                    budget,
                    heap,
                    target,
                    value,
                    Intrinsic::IteratorPrototype,
                )?
                else {
                    return Ok(TYPE_ERROR);
                };
                pin!(construct(host, budget, heap, prototype)).await
            }
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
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
