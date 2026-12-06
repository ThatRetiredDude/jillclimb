//! ECMA-262 §7.4 synchronous iterator protocol for resumable built-ins.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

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
        Self::captured(object, next)
    }

    /// Rebuild an earlier capture without repeating observable property
    /// reads. Handles are checked against the heap when used.
    pub const fn captured(object: ObjectId, next: Option<ObjectId>) -> Self {
        Self { object, next }
    }

    pub const fn iterator(self) -> ObjectId {
        self.object
    }

    pub const fn next_method(self) -> Option<ObjectId> {
        self.next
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
        pin!(Source::Iterable.open(host, budget, heap, source)).await
    }

    /// `GetIteratorFlattenable` accepts a bare iterator when the
    /// iterator method is null or undefined. Only Iterator.from also
    /// admits primitive strings.
    pub async fn flattenable<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Value,
        strings: Strings,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match (source, strings) {
            (Value::Object(_), _) | (Value::String(_), Strings::Iterate) => {
                pin!(Source::Flattenable.open(host, budget, heap, source)).await
            }
            _ => {
                budget.charge(host, Resource::Fuel, 1)?;
                Ok(Progress::complete(TYPE_ERROR))
            }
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
        self.advance(host, budget, heap, Read::Value)
    }

    /// `IteratorStep` returns the original result object without
    /// accessing its value. Iterator.prototype.drop uses this to skip.
    pub fn step_result<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.advance(host, budget, heap, Read::Result)
    }

    fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        read: Read,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        heap.kind(self.object)?;
        if let Some(callee) = self.next
            && heap.kind(callee)?.is_callable()
        {
            Ok(Progress::call(
                callee,
                Value::Object(self.object),
                Stage::Result(read),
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

/// Which primitive inputs `GetIteratorFlattenable` may iterate.
#[derive(Clone, Copy, Debug)]
pub enum Strings {
    Iterate,
    Reject,
}

#[derive(Clone, Copy, Debug)]
enum Source {
    Iterable,
    Flattenable,
}

impl Source {
    async fn open<H>(
        self,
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
        let method = pin!(access::get_v(host, budget, heap, source, key)).await?;
        match method {
            Some(Get::Getter(callee)) => {
                Ok(Progress::call(callee, source, Stage::Method(source, self)))
            }
            Some(Get::Value(method)) => self.method(host, budget, heap, source, method),
            None => Ok(Progress::complete(TYPE_ERROR)),
        }
    }

    fn method<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
        method: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Self::Flattenable = self
            && matches!(method, Value::Null | Value::Undefined)
            && let Value::Object(object) = source
        {
            return Record::direct(host, budget, heap, object);
        }
        Record::from_method(host, budget, heap, source, method)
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
    /// Async iteration awaits the result of calling next or return.
    /// It reads the iterator's getters synchronously.
    pub const fn awaits_result(self) -> bool {
        matches!(self.0, Stage::Result(_) | Stage::Closed(_))
    }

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
            Stage::Method(source, kind) => kind.method(host, budget, heap, source, value),
            Stage::Iterator => {
                let Value::Object(object) = value else {
                    return Ok(Progress::complete(TYPE_ERROR));
                };
                Record::direct(host, budget, heap, object)
            }
            Stage::Next(object) => Ok(Progress::Opened(Record::new(object, value))),
            Stage::Result(read) => {
                let Value::Object(object) = value else {
                    return Ok(Progress::complete(TYPE_ERROR));
                };
                match named(host, budget, heap, object, &b"done".map(u16::from))? {
                    Get::Getter(callee) => {
                        Ok(Progress::call(callee, value, Stage::Done(object, read)))
                    }
                    Get::Value(done) => read_value(host, budget, heap, object, done, read),
                }
            }
            Stage::Done(object, read) => read_value(host, budget, heap, object, value, read),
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
    Method(Value, Source),
    Iterator,
    Next(ObjectId),
    Result(Read),
    Done(ObjectId, Read),
    Value,
    Return(ObjectId, BuiltinStep),
    Closed(BuiltinStep),
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Value,
    Result,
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
    read: Read,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    if coerce::to_boolean(heap, done)? {
        return Ok(Progress::Done);
    }
    if let Read::Result = read {
        return Ok(Progress::Value(Value::Object(object)));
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
