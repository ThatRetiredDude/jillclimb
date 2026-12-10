//! Iterator constructor, prototype accessors and synchronous consumers.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, IteratorMethod};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(ObjectId),
    Write(jillclimb_prototype_setter::Resume),
    Wrap(jillclimb_iterator_wrap::Resume),
    Visit(jillclimb_iterator_visit::Resume),
    Lazy(jillclimb_iterator_lazy::Resume),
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
    budget.charge_fuel(host, 1).await?;
    if method == IteratorMethod::Constructor {
        return pin!(constructor(host, budget, heap, call.new_target)).await;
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
        let mut step = Err(Fault::InvalidState);
        pin!(jillclimb_call::wrap(
            pin!(jillclimb_iterator_visit::begin(
                host, budget, heap, method, call
            )),
            |r| Resume(Next::Visit(r)),
            &mut step
        ))
        .await;
        return step;
    }
    if matches!(
        method,
        IteratorMethod::Dispose
            | IteratorMethod::From
            | IteratorMethod::WrapNext
            | IteratorMethod::WrapReturn
    ) {
        let step = pin!(jillclimb_iterator_wrap::begin(
            host, budget, heap, method, call
        ))
        .await?;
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
        let step = pin!(jillclimb_iterator_lazy::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return Ok(step.map_resume(|r| Resume(Next::Lazy(r))));
    }
    if let Some(setter) = jillclimb_prototype_setter::Setter::iterator(method) {
        let step = pin!(jillclimb_prototype_setter::begin(
            host, budget, heap, setter, call
        ))
        .await?;
        return Ok(step.map_resume(|r| Resume(Next::Write(r))));
    }
    let value = if method == IteratorMethod::GetConstructor {
        Value::Object(heap.intrinsic(Intrinsic::Iterator)?)
    } else if method == IteratorMethod::GetToStringTag {
        Value::String(
            pin!(jillclimb_coerce::ascii_string(
                host,
                budget,
                heap,
                b"Iterator"
            ))
            .await?,
        )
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
    budget.charge_fuel(host, 1).await?;
    let mut step = Err(Fault::InvalidState);
    match next.0 {
        Next::Lazy(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume(Next::Lazy(r)),
                &mut step
            ))
            .await;
            step
        }
        Next::Visit(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume(Next::Visit(r)),
                &mut step
            ))
            .await;
            step
        }
        Next::Write(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume(Next::Write(r)),
                &mut step
            ))
            .await;
            step
        }
        Next::Wrap(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(host, budget, heap, result)),
                |r| Resume(Next::Wrap(r)),
                &mut step
            ))
            .await;
            step
        }
        Next::Prototype(target) => match result {
            Ok(value) => {
                let Some(prototype) = jillclimb_constructor_prototype::finish(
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
                pin!(create_instance(host, budget, heap, prototype)).await
            }
            Err(reason) => Ok(Step::Complete(BuiltinStep::Throw(reason))),
        },
    }
}

/// Only a different new target reaches `GetPrototypeFromConstructor`.
async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Option<ObjectId>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let issue = match target {
        None => Diagnostic::Type("Iterator constructor must be called with 'new'"),
        Some(target) if target == heap.intrinsic(Intrinsic::Iterator)? => {
            Diagnostic::Type("Abstract class Iterator cannot be constructed directly")
        }
        Some(target) => {
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                Intrinsic::IteratorPrototype
            ))
            .await?;
            return match step {
                Prototype::Ready(prototype) => {
                    pin!(create_instance(host, budget, heap, prototype)).await
                }
                Prototype::Invoke(step) => {
                    Ok(step.map_resume(|()| Resume(Next::Prototype(target))))
                }
            };
        }
    };
    let object = pin!(issue.create(host, budget, heap)).await?;
    Ok(Step::Complete(BuiltinStep::Throw(Value::Object(object))))
}

async fn create_instance<H>(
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
