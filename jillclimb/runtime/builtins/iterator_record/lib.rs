//! ECMA-262 §7.4 synchronous iterator protocol for resumable built-ins.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, Selection};
use jillclimb_intrinsic::{IteratorField, WellKnownSymbol};
use jillclimb_iterator_argument::Rejection;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
        Ok(pin!(Protocol::Iterable.open(host, budget, heap, source))
            .await?
            .plain())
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
        Ok(pin!(Self::input(host, budget, heap, source, strings))
            .await?
            .plain())
    }

    pub async fn input<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Value,
        strings: Strings,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Strings::Iterate = strings {
            if let Value::String(_) = source {
                return pin!(Protocol::Flattenable.open(host, budget, heap, source)).await;
            }
            if !matches!(source, Value::Object(_)) {
                budget.charge(host, Resource::Fuel, 1)?;
                return Ok(Checked::Rejected(Rejection::StringOrObject(source)));
            }
        }
        Protocol::Flattenable.check(host, budget, heap, source)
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
        Ok(Self::check_method(host, budget, heap, source, method)?.plain())
    }

    fn check_method<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
        method: Value,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Value::Object(callee) = method
            && heap.kind(callee)?.is_callable()
        {
            Ok(Checked::Ready(Progress::call(
                callee,
                source,
                Stage::Iterator,
            )))
        } else {
            Ok(Checked::Rejected(Rejection::Callable(method)))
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
        let step = field(host, budget, heap, object, IteratorField::Next)?;
        if let CallStep::Complete(BuiltinStep::Return(next)) = step {
            return Ok(Progress::Opened(Self::new(object, next)));
        }
        Ok(Progress::pending(step, Stage::Next(object)))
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
pub enum Protocol {
    Iterable,
    Flattenable,
}

impl Protocol {
    /// Reject all primitives before looking up the iterator method.
    /// Object-only protocols do not need wrapper storage.
    pub fn object<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(self.check(host, budget, heap, source)?.plain())
    }

    pub fn check<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let Value::Object(object) = source else {
            return Ok(Checked::Rejected(Rejection::Object(source)));
        };
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator)?);
        let step = jillclimb_proxy_trap::read_key(host, budget, heap, object, key, source)?;
        self.lookup(host, budget, heap, source, step)
    }

    async fn open<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: Value,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge_fuel(host, 1).await?;
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator)?);
        let step = pin!(jillclimb_proxy_trap::read_key_v(
            host, budget, heap, source, key
        ))
        .await?;
        self.lookup(host, budget, heap, source, step)
    }

    fn lookup<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
        step: CallStep<()>,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let CallStep::Complete(BuiltinStep::Return(method)) = step {
            return self.method(host, budget, heap, source, method);
        }
        Ok(Checked::Ready(Progress::pending(
            step,
            Stage::Method(source, self),
        )))
    }

    fn method<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        source: Value,
        method: Value,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Self::Flattenable = self
            && matches!(method, Value::Null | Value::Undefined)
            && let Value::Object(object) = source
        {
            return Record::direct(host, budget, heap, object).map(Checked::Ready);
        }
        Record::check_method(host, budget, heap, source, method)
    }
}

/// Rejections belong to this protocol. An exception from a proxy,
/// getter or guest method remains a completion in Ready.
pub enum Checked {
    Ready(Progress),
    Rejected(Rejection),
}

impl Checked {
    /// Synchronous consumers leave error creation to the VM.
    const fn plain(self) -> Progress {
        match self {
            Self::Ready(progress) => progress,
            Self::Rejected(_) => Progress::complete(TYPE_ERROR),
        }
    }

    pub async fn report<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Ready(progress) => Ok(progress),
            Self::Rejected(reason) => {
                let error = pin!(reason.create(host, budget, heap)).await?;
                Ok(Progress::complete(BuiltinStep::Throw(Value::Object(error))))
            }
        }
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
    fn closing(step: CallStep<Closing>) -> Self {
        Self::Step(step.map_resume(|next| Resume(Stage::Close(next))))
    }

    fn pending(step: CallStep<()>, stage: Stage) -> Self {
        Self::Step(step.map_resume(|()| Resume(stage)))
    }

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
    /// Only the value-producing next call and the close call can be
    /// parked by an async consumer. Getters cannot be installed by restore.
    pub const fn parked(self) -> Option<Await> {
        match self.0 {
            Stage::Result(Read::Value) => Some(Await::Next),
            Stage::Close(next) => match next.stage {
                Return::Method(_) => None,
                Return::Result => Some(Await::Close(next.original)),
            },
            Stage::Method(..)
            | Stage::Iterator
            | Stage::Next(_)
            | Stage::Result(Read::Result)
            | Stage::Done(..)
            | Stage::Value => None,
        }
    }

    /// Async iteration awaits the result of calling next or return.
    /// It reads the iterator's getters synchronously.
    pub const fn awaits_result(self) -> bool {
        matches!(self.0, Stage::Result(_)) || self.parked().is_some()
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
        Ok(self.check(host, budget, heap, result)?.plain())
    }

    pub fn check<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<Checked, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let progress = match (self.0, result) {
            (Stage::Close(next), result) => next.accept(heap, result).map(Progress::closing),
            (_, Err(error)) => Ok(Progress::complete(BuiltinStep::Throw(error))),
            (Stage::Method(source, kind), Ok(value)) => {
                return kind.method(host, budget, heap, source, value);
            }
            (Stage::Iterator, Ok(value)) => {
                let Value::Object(object) = value else {
                    return Ok(Checked::Rejected(Rejection::Object(value)));
                };
                Record::direct(host, budget, heap, object)
            }
            (Stage::Next(object), Ok(value)) => Ok(Progress::Opened(Record::new(object, value))),
            (Stage::Result(read), Ok(value)) => {
                let Value::Object(object) = value else {
                    return Ok(Checked::Rejected(Rejection::Next));
                };
                let step = field(host, budget, heap, object, IteratorField::Done)?;
                if let CallStep::Complete(BuiltinStep::Return(done)) = step {
                    return read_value(host, budget, heap, object, done, read).map(Checked::Ready);
                }
                Ok(Progress::pending(step, Stage::Done(object, read)))
            }
            (Stage::Done(object, read), Ok(value)) => {
                read_value(host, budget, heap, object, value, read)
            }
            (Stage::Value, Ok(value)) => Ok(Progress::Value(value)),
        }?;
        Ok(Checked::Ready(progress))
    }
}

/// A captured iterator call awaiting its result.
#[derive(Clone, Copy, Debug)]
pub enum Await {
    Next,
    Close(BuiltinStep),
}

impl Await {
    pub const fn resume(self) -> Resume {
        match self {
            Self::Next => Resume(Stage::Result(Read::Value)),
            Self::Close(original) => Resume(Stage::Close(Closing {
                stage: Return::Result,
                original,
            })),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method(Value, Protocol),
    Iterator,
    Next(ObjectId),
    Result(Read),
    Done(ObjectId, Read),
    Value,
    Close(Closing),
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Value,
    Result,
}

/// A pending `IteratorClose`. Only the return getter and method can
/// suspend it. Neither can open the iterator or produce another item.
#[derive(Clone, Copy, Debug)]
pub struct Closing {
    stage: Return,
    original: BuiltinStep,
}

impl Closing {
    pub fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
        original: BuiltinStep,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let next = Self {
            stage: Return::Method(object),
            original,
        };
        let step = field(host, budget, heap, object, IteratorField::Return)?;
        match step {
            CallStep::Complete(BuiltinStep::Return(value)) => next.accept(heap, Ok(value)),
            CallStep::Complete(error @ (BuiltinStep::Error(_) | BuiltinStep::Throw(_))) => {
                Ok(next.failed(error))
            }
            CallStep::Call { .. } | CallStep::Forward { .. } => Ok(step.map_resume(|()| next)),
        }
    }

    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        self.accept(heap, result)
    }

    fn accept<H>(
        self,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = match result {
            Ok(value) => value,
            Err(reason) => return Ok(self.failed(BuiltinStep::Throw(reason))),
        };
        match self.stage {
            Return::Method(object) => {
                if matches!(value, Value::Undefined | Value::Null) {
                    return Ok(CallStep::Complete(self.original));
                }
                if let Value::Object(callee) = value
                    && heap.kind(callee)?.is_callable()
                {
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(object),
                        args: Arguments::None,
                        resume: Self {
                            stage: Return::Result,
                            ..self
                        },
                    });
                }
            }
            Return::Result => {
                if matches!(value, Value::Object(_)) {
                    return Ok(CallStep::Complete(self.original));
                }
            }
        }
        Ok(self.failed(TYPE_ERROR))
    }

    const fn failed(self, error: BuiltinStep) -> CallStep<Self> {
        CallStep::Complete(match self.original {
            BuiltinStep::Return(_) => error,
            BuiltinStep::Error(_) | BuiltinStep::Throw(_) => self.original,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Return {
    Method(ObjectId),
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
    Closing::begin(host, budget, heap, object, completion).map(Progress::closing)
}

/// Resolve a retained protocol key through the original Reflect method
/// when an object or a prototype intercepts the read.
pub fn field<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    name: IteratorField,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(id) = heap.find(host, budget, name.units())? else {
        // Bare heaps can lack a spelling. Only a genuinely absent
        // property may take this path. Initialized realms retain all five.
        if !matches!(
            jillclimb_heap::select_named(host, budget, heap, object, name.units())?,
            Selection::Absent
        ) {
            return Err(Fault::InvalidState);
        }
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
    };
    jillclimb_proxy_trap::read_key(
        host,
        budget,
        heap,
        object,
        PropertyKey::String(id),
        Value::Object(object),
    )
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
    if jillclimb_coerce::to_boolean(heap, done)? {
        return Ok(Progress::Done);
    }
    if let Read::Result = read {
        return Ok(Progress::Value(Value::Object(object)));
    }
    let step = field(host, budget, heap, object, IteratorField::Value)?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        return Ok(Progress::Value(value));
    }
    Ok(Progress::pending(step, Stage::Value))
}
