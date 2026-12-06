//! Function.prototype.call, Function.prototype.apply and the argument
//! extraction shared with Reflect.apply and Reflect.construct.
#![no_std]
#![forbid(unsafe_code)]

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use heap::{Heap, HeapHost};
use intrinsic::FunctionMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Continuation for `CreateListFromArrayLike`. The length is captured once.
/// Every element lookup observes prior getters and uses the original object.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length,
    Primitive(primitive::Resume),
    Element {
        object: ObjectId,
        index: usize,
        count: usize,
    },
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

/// Run `LengthOfArrayLike` after checking the target and any new target.
/// On success the VM reserves a frame window of the returned integer length.
pub async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match array_like::length_get(host, budget, heap, object).await? {
        Get::Getter(callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(object),
            args: Arguments::None,
            resume: Resume(Phase::Length),
        }),
        Get::Value(value) => {
            let step = primitive::begin(host, budget, heap, value, Hint::Number).await?;
            to_length(host, budget, heap, step)
        }
    }
}

/// Collect arguments into unpublished frame registers. On a throw or
/// terminal fault the VM must discard the window without calling the target.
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
    elements(host, budget, heap, object, window, 0).await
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
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let step = match resume.0 {
        Phase::Length => primitive::begin(host, budget, heap, value, Hint::Number).await?,
        Phase::Primitive(next) => primitive::resume(host, budget, heap, next, Ok(value)).await?,
        Phase::Element {
            object,
            index,
            count,
        } => {
            if window.len() != count {
                return Err(Fault::Capacity);
            }
            *window.get_mut(index).ok_or(Fault::Capacity)? = value;
            let next = index.checked_add(1).ok_or(Fault::Overflow)?;
            return elements(host, budget, heap, object, window, next).await;
        }
    };
    to_length(host, budget, heap, step)
}

fn to_length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    step: CallStep<primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|next| Resume(Phase::Primitive(next))));
    };
    let Some(number) = coerce::to_number(host, budget, heap, value)? else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
        Length::from_number(number).number(),
    ))))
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
        let value = match array_like::element_get(host, budget, heap, object, index).await? {
            None => Value::Undefined,
            Some(Get::Value(value)) => value,
            Some(Get::Getter(callee)) => {
                return Ok(CallStep::Call {
                    callee,
                    receiver: Value::Object(object),
                    args: Arguments::None,
                    resume: Resume(Phase::Element {
                        object,
                        index,
                        count,
                    }),
                });
            }
        };
        *window.get_mut(index).ok_or(Fault::Capacity)? = value;
    }
    budget.check(host)?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
}
