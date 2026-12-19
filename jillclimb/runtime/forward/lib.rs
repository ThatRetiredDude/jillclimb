//! Function.prototype.call, Function.prototype.apply and the argument
//! extraction shared with Reflect.apply and Reflect.construct.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Call,
    Apply,
}

/// Continuation for `CreateListFromArrayLike`. The length is captured once.
/// Every element lookup observes prior getters and uses the original object.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Element>);

#[derive(Clone, Copy, Debug)]
struct Element {
    object: ObjectId,
    index: usize,
    count: usize,
}

/// Request a call without converting the receiver. The target's own
/// [[Call]] behavior determines whether to box it or discard it.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(callee) = call.receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    if call.new_target.is_some() || !heap.kind(callee)?.is_callable() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let args = match method {
        Method::Call => Source::Skip(1),
        Method::Apply => match call.arg(1) {
            Value::Undefined | Value::Null => Source::Values(Arguments::None),
            Value::Object(object) => Source::ArrayLike(object),
            Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => {
                return Ok(CallStep::Complete(TYPE_ERROR));
            }
        },
    };
    Ok(CallStep::Forward {
        callee,
        receiver: call.arg(0),
        new_target: None,
        args,
        resume: (),
    })
}

/// The VM captures the length using `LengthOfArrayLike` and supplies an
/// unpublished frame window of that size. A failed window must be discarded.
pub async fn fill<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    window: &mut [Value],
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    if heap.try_copy_dense_array(host, budget, object, window)? {
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
    }
    pin!(elements(host, budget, heap, object, window, 0)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    window: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let resume = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    heap.check_value(value)?;
    if window.len() != resume.count {
        return Err(Fault::Capacity);
    }
    *window.get_mut(resume.index).ok_or(Fault::Capacity)? = value;
    let next = resume.index.checked_add(1).ok_or(Fault::Overflow)?;
    pin!(elements(host, budget, heap, resume.object, window, next)).await
}

async fn elements<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    window: &mut [Value],
    first: usize,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let count = window.len();
    for index in first..count {
        budget.charge_fuel(host, 1).await?;
        let mut digits = [0; 20];
        let name = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let step = pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, object, name
        ))
        .await?;
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            *window.get_mut(index).ok_or(Fault::Capacity)? = value;
        } else {
            return step.try_map_resume(|()| {
                heap.suspend_getter(Element {
                    object,
                    index,
                    count,
                })
                .map(Resume)
            });
        }
    }
    budget.check(host)?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
}
