//! Function.prototype.call, Function.prototype.apply and the argument
//! extraction shared with Reflect.apply and Reflect.construct.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::FunctionMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Continuation for `CreateListFromArrayLike`. The length is captured once.
/// Every element lookup observes prior getters and uses the original object.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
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
    method: FunctionMethod,
    call: Call<'_>,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(callee) = call.receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    if call.new_target.is_some() || !heap.kind(callee)?.is_callable() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let args = if method == FunctionMethod::Call {
        Source::Skip(1)
    } else if method == FunctionMethod::Apply {
        match call.arg(1) {
            Value::Undefined | Value::Null => Source::Values(Arguments::None),
            Value::Object(object) => Source::ArrayLike(object),
            Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => {
                return Ok(CallStep::Complete(TYPE_ERROR));
            }
        }
    } else {
        return Err(Fault::InvalidState);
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
    budget.charge(host, Resource::Fuel, 1)?;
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
        budget.charge(host, Resource::Fuel, 1)?;
        let mut digits = [0; 20];
        let name = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let step = pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, object, name
        ))
        .await?;
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            *window.get_mut(index).ok_or(Fault::Capacity)? = value;
        } else {
            return Ok(step.map_resume(|()| Resume {
                object,
                index,
                count,
            }));
        }
    }
    budget.check(host)?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
}
