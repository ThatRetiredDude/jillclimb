//! ECMA-262 §7.4 synchronous iterator protocol for resumable built-ins.
#![forbid(unsafe_code)]
#![no_std]

use access::{Get, named};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use intrinsic::WellKnownSymbol;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Save this record while stepping an iterator. Stop on `Done` or a guest
/// exception from the step. Only a failure in the consumer calls `close`.
#[derive(Clone, Copy, Debug)]
pub struct Record {
    object: ObjectId,
    next: Option<ObjectId>,
}

impl Record {
    /// Non-object next methods all throw on the first step. Keep only a
    /// possible callee in the cursor without testing callability early.
    const fn new(object: ObjectId, next: Value) -> Self {
        let next = if let Value::Object(id) = next {
            Some(id)
        } else {
            None
        };
        Self { object, next }
    }

    /// Synchronous `GetIterator`. Getter and method receive the original
    /// value even if lookup required wrapping a primitive.
    pub async fn open<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator)?);
        match access::get_v(host, budget, heap, source, key).await? {
            Some(Get::Getter(callee)) => Ok(Progress::call(callee, source, Stage::Method(source))),
            Some(Get::Value(method)) => Self::from_method(host, budget, heap, source, method),
            None => Ok(Progress::complete(TYPE_ERROR)),
        }
    }

    /// `GetIteratorFromMethod`, also used with the keys method of a set-like object.
    pub fn from_method<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
        method: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Value::Object(callee) = method
            && heap.kind(callee)?.is_callable()
        {
            Ok(Progress::call(callee, source, Stage::Iterator))
        } else {
            Ok(Progress::complete(TYPE_ERROR))
        }
    }

    /// `GetIteratorDirect`. Retrieve next only once, without testing it
    /// for callability until the first step.
    pub fn direct<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match named(host, budget, heap, object, &b"next".map(u16::from))? {
            Get::Getter(callee) => Ok(Progress::call(
                callee,
                Value::Object(object),
                Stage::Next(object),
            )),
            Get::Value(next) => Ok(Progress::Opened(Self::new(object, next))),
        }
    }

    /// `IteratorStepValue`. The returned call uses the cached next method.
    pub fn step<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(callee) = self.next
            && heap.kind(callee)?.is_callable()
        {
            Ok(Progress::call(
                callee,
                Value::Object(self.object),
                Stage::Result,
            ))
        } else {
            Ok(Progress::complete(TYPE_ERROR))
        }
    }

    /// `IteratorClose`. Resolve return at close time. A pending throw
    /// overrides guest errors during close, including a non-object result.
    pub fn close<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        completion: BuiltinStep,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        close(host, budget, heap, self.object, completion)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    Opened(Record),
    Value(Value),
    Done,
    /// A guest call, exception or final completion from closing.
    Step(CallStep<Resume>),
}

impl Progress {
    const fn complete(outcome: BuiltinStep) -> Self {
        Self::Step(CallStep::Complete(outcome))
    }
    const fn call(callee: ObjectId, receiver: Value, stage: Stage) -> Self {
        Self::Step(CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: Resume(stage),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Stage);

impl Resume {
    /// Only guest throw completions pass through here. Terminal faults
    /// bypass all guest continuations, including close.
    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                let thrown = BuiltinStep::Throw(error);
                if let Stage::Return(_, original) | Stage::Closed(original) = self.0 {
                    return Ok(close_error(original, thrown));
                }
                return Ok(Progress::complete(thrown));
            }
        };
        match self.0 {
            Stage::Method(source) => Record::from_method(host, budget, heap, source, value),
            Stage::Iterator => {
                let Value::Object(object) = value else {
                    return Ok(Progress::complete(TYPE_ERROR));
                };
                Record::direct(host, budget, heap, object)
            }
            Stage::Next(object) => Ok(Progress::Opened(Record::new(object, value))),
            Stage::Result => {
                let Value::Object(object) = value else {
                    return Ok(Progress::complete(TYPE_ERROR));
                };
                match named(host, budget, heap, object, &b"done".map(u16::from))? {
                    Get::Getter(callee) => Ok(Progress::call(callee, value, Stage::Done(object))),
                    Get::Value(done) => read_value(host, budget, heap, object, done),
                }
            }
            Stage::Done(object) => read_value(host, budget, heap, object, value),
            Stage::Value => Ok(Progress::Value(value)),
            Stage::Return(object, original) => close_with(heap, object, original, value),
            Stage::Closed(original) => {
                if matches!(value, Value::Object(_)) {
                    Ok(Progress::complete(original))
                } else {
                    Ok(close_error(original, TYPE_ERROR))
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method(Value),
    Iterator,
    Next(ObjectId),
    Result,
    Done(ObjectId),
    Value,
    Return(ObjectId, BuiltinStep),
    Closed(BuiltinStep),
}

/// Close using only the original iterator. A promise rejection handler
/// need not retain the next method or retrieve it again.
pub fn close<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    completion: BuiltinStep,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    match named(host, budget, heap, object, &b"return".map(u16::from))? {
        Get::Getter(callee) => Ok(Progress::call(
            callee,
            Value::Object(object),
            Stage::Return(object, completion),
        )),
        Get::Value(method) => close_with(heap, object, completion, method),
    }
}

fn read_value<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    done: Value,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    if coerce::to_boolean(heap, done)? {
        return Ok(Progress::Done);
    }
    match named(host, budget, heap, object, &b"value".map(u16::from))? {
        Get::Getter(callee) => Ok(Progress::call(callee, Value::Object(object), Stage::Value)),
        Get::Value(value) => Ok(Progress::Value(value)),
    }
}

fn close_with<H>(
    heap: &Heap<H>,
    object: ObjectId,
    original: BuiltinStep,
    method: Value,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(method, Value::Undefined | Value::Null) {
        return Ok(Progress::complete(original));
    }
    if let Value::Object(callee) = method
        && heap.kind(callee)?.is_callable()
    {
        Ok(Progress::call(
            callee,
            Value::Object(object),
            Stage::Closed(original),
        ))
    } else {
        Ok(close_error(original, TYPE_ERROR))
    }
}

const fn close_error(original: BuiltinStep, error: BuiltinStep) -> Progress {
    match original {
        BuiltinStep::Return(_) => Progress::complete(error),
        BuiltinStep::Error(_) | BuiltinStep::Throw(_) => Progress::complete(original),
    }
}
