//! Array predicates and reductions. Getter and callback calls use VM frames.
#![no_std]
#![forbid(unsafe_code)]

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::{to_boolean, to_number};
use heap::{Heap, HeapHost};
use intrinsic::ArrayMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

pub type Step = CallStep<Resume>;

/// Only the executing VM can supply a call's guest return or throw.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Length(Start),
    Element(Iteration, Length),
    Callback(Iteration, Value),
}

#[derive(Clone, Copy, Debug)]
struct Start {
    object: ObjectId,
    callback: Value,
    argument: Option<Value>,
    method: Method,
    reverse: bool,
}

#[derive(Clone, Copy, Debug)]
struct Iteration {
    object: ObjectId,
    callback: ObjectId,
    argument: Option<Value>,
    method: Method,
    reverse: bool,
    start: usize,
    end: usize,
}

impl Iteration {
    /// Take one position from the captured range. No property value is
    /// captured until its turn, including after an intervening guest call.
    fn next<E>(&mut self) -> Result<Option<Length>, Fault<E>> {
        if self.start == self.end {
            return Ok(None);
        }
        let index = if self.reverse {
            self.end = self.end.checked_sub(1).ok_or(Fault::InvalidState)?;
            self.end
        } else {
            let index = self.start;
            self.start = self.start.checked_add(1).ok_or(Fault::Overflow)?;
            index
        };
        Ok(Some(Length::new(index).ok_or(Fault::InvalidState)?))
    }

    fn element(&mut self, index: Length, value: Value) -> Option<Step> {
        let index = Value::Number(index.number());
        let object = Value::Object(self.object);
        let (receiver, args) = if self.method == Method::Reduce {
            let Some(accumulator) = self.argument else {
                self.argument = Some(value);
                return None;
            };
            (
                Value::Undefined,
                Arguments::Four([accumulator, value, index, object]),
            )
        } else {
            (
                self.argument.unwrap_or(Value::Undefined),
                Arguments::Three([value, index, object]),
            )
        };
        let found = if self.method == Method::FindIndex {
            index
        } else {
            value
        };
        Some(Step::Call {
            callee: self.callback,
            receiver,
            args,
            resume: Resume(Next::Callback(*self, found)),
        })
    }

    fn returned<H>(
        &mut self,
        heap: &Heap<H>,
        found: Value,
        result: Value,
    ) -> Result<Option<Value>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self.method {
            Method::ForEach => None,
            Method::Reduce => {
                self.argument = Some(result);
                None
            }
            Method::Find | Method::FindIndex => to_boolean(heap, result)?.then_some(found),
            Method::Some => to_boolean(heap, result)?.then_some(Value::Boolean(true)),
            Method::Every => (!to_boolean(heap, result)?).then_some(Value::Boolean(false)),
        })
    }

    const fn finish(self) -> Step {
        let value = match self.method {
            Method::ForEach | Method::Find => Value::Undefined,
            Method::FindIndex => Value::Number(-1.0),
            Method::Some => Value::Boolean(false),
            Method::Every => Value::Boolean(true),
            Method::Reduce => {
                let Some(accumulator) = self.argument else {
                    return TYPE_ERROR;
                };
                accumulator
            }
        };
        Step::Complete(BuiltinStep::Return(value))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Method {
    ForEach,
    Some,
    Every,
    Find,
    FindIndex,
    Reduce,
}

impl Method {
    const fn from_array(method: ArrayMethod) -> Option<Self> {
        if let ArrayMethod::ForEach = method {
            Some(Self::ForEach)
        } else if let ArrayMethod::Some = method {
            Some(Self::Some)
        } else if let ArrayMethod::Every = method {
            Some(Self::Every)
        } else if matches!(method, ArrayMethod::Find | ArrayMethod::FindLast) {
            Some(Self::Find)
        } else if matches!(method, ArrayMethod::FindIndex | ArrayMethod::FindLastIndex) {
            Some(Self::FindIndex)
        } else if matches!(method, ArrayMethod::Reduce | ArrayMethod::ReduceRight) {
            Some(Self::Reduce)
        } else {
            None
        }
    }
}

pub const fn handles(method: ArrayMethod) -> bool {
    Method::from_array(method).is_some()
}

/// Read length before reporting a non-callable argument, even on an
/// empty receiver. Preserve omitted initial values across length getters.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let reverse = matches!(
        method,
        ArrayMethod::FindLast | ArrayMethod::FindLastIndex | ArrayMethod::ReduceRight
    );
    let method = Method::from_array(method).ok_or(Fault::Unsupported)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let callback = call.arg(0);
    let argument = call.args.get(1).copied();
    heap.check_value(callback)?;
    if let Some(value) = argument {
        heap.check_value(value)?;
    }
    let Some(object) = to_object(host, budget, heap, call.receiver).await? else {
        return Ok(TYPE_ERROR);
    };
    let next = Next::Length(Start {
        object,
        callback,
        argument,
        method,
        reverse,
    });
    match array_like::length_get(host, budget, heap, object).await? {
        Get::Getter(callee) => Ok(getter(callee, object, next)),
        Get::Value(length) => resume(host, budget, heap, Resume(next), Ok(length)).await,
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let mut iteration = match resume.0 {
        Next::Length(start) => {
            // TODO(anp) resume object-to-number conversion through the coercion continuation.
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            let Value::Object(callback) = start.callback else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(callback)?.is_callable() {
                return Ok(TYPE_ERROR);
            }
            Iteration {
                object: start.object,
                callback,
                argument: start.argument,
                method: start.method,
                reverse: start.reverse,
                start: 0,
                end: Length::from_number(number).get(),
            }
        }
        Next::Element(mut iteration, index) => {
            if let Some(step) = iteration.element(index, value) {
                return Ok(step);
            }
            iteration
        }
        Next::Callback(mut iteration, found) => {
            if let Some(value) = iteration.returned(heap, found, value)? {
                return Ok(Step::Complete(BuiltinStep::Return(value)));
            }
            iteration
        }
    };
    while let Some(index) = iteration.next()? {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = iteration.object;
        let value = match array_like::element_get(host, budget, heap, object, index.get()).await? {
            Some(Get::Getter(callee)) => {
                return Ok(getter(callee, object, Next::Element(iteration, index)));
            }
            Some(Get::Value(value)) => value,
            None if matches!(iteration.method, Method::Find | Method::FindIndex) => {
                Value::Undefined
            }
            None => continue,
        };
        if let Some(step) = iteration.element(index, value) {
            return Ok(step);
        }
    }
    Ok(iteration.finish())
}

const fn getter(callee: ObjectId, object: ObjectId, next: Next) -> Step {
    Step::Call {
        callee,
        receiver: Value::Object(object),
        args: Arguments::None,
        resume: Resume(next),
    }
}
