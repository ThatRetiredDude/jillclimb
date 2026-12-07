//! ECMAScript Array factories. The VM retains the arguments,
//! including the mapper and its receiver, across guest callbacks.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_write::Action;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, index_units};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use jillclimb_iterator_record::{Await, Progress, Record};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

type Step = CallStep<Resume>;

/// Await applies to guest values only. Terminal failures never enter
/// the guest promise rejection or iterator close paths.
#[derive(Debug)]
pub enum Operation<R: Copy = Resume> {
    Run(CallStep<R>),
    Await(Value, R),
}

impl Operation {
    const fn synchronous<E>(self) -> Result<Step, Fault<E>> {
        match self {
            Self::Run(step) => Ok(step),
            Self::Await(..) => Err(Fault::InvalidState),
        }
    }
}

impl<R: Copy> Operation<R> {
    /// Preserve the callback or await while adding the caller's state.
    pub fn map_resume<T>(self, map: impl FnOnce(R) -> T) -> Operation<T>
    where
        T: Copy,
    {
        match self {
            Self::Run(step) => Operation::Run(step.map_resume(map)),
            Self::Await(value, next) => Operation::Await(value, map(next)),
        }
    }
}

/// The host and realm are borrowed only for the duration of one native step.
pub struct Factory<'a, H: HeapHost, C> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    call: Call<'a>,
    is_constructor: C,
}

impl<'a, H, C> Factory<'a, H, C>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    pub const fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        call: Call<'a>,
        is_constructor: C,
    ) -> Self {
        Self {
            host,
            budget,
            heap,
            call,
            is_constructor,
        }
    }

    pub async fn begin(&mut self, method: ArrayMethod) -> Result<Step, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        if self.call.new_target.is_some() {
            return Ok(Step::Complete(TYPE_ERROR));
        }
        if method == ArrayMethod::Of {
            let length = Length::new(self.call.args.len()).ok_or(Fault::Overflow)?;
            return pin!(self.construct(Plan::Ready(Input::Arguments(length), Mode::Sync)))
                .await?
                .synchronous();
        }
        if method != ArrayMethod::From {
            return Err(Fault::InvalidState);
        }
        if !self.valid_mapper()? {
            return Ok(Step::Complete(TYPE_ERROR));
        }
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Iterator)?);
        let items = self.call.arg(0);
        let step = pin!(jillclimb_proxy_trap::read_key_v(
            self.host,
            self.budget,
            self.heap,
            items,
            key
        ))
        .await?;
        if let CallStep::Complete(BuiltinStep::Return(method)) = step {
            pin!(self.method(method)).await?.synchronous()
        } else {
            Ok(step.map_resume(|()| Resume(Phase::Method)))
        }
    }

    pub async fn resume(
        &mut self,
        resume: Resume,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>> {
        pin!(self.proceed(resume, result)).await?.synchronous()
    }

    /// Validate mapping before looking up either iterator method.
    pub fn valid_mapper(&self) -> Result<bool, Fault<H::Error>> {
        let map = self.call.arg(1);
        Ok(matches!(map, Value::Undefined) || self.callable(map)?.is_some())
    }

    /// Array.fromAsync opens its iterator before constructing the target.
    /// The caller supplies an async iterator or its async-from-sync wrapper.
    pub async fn start_async(
        &mut self,
        record: Option<Record>,
    ) -> Result<Operation, Fault<H::Error>> {
        match record {
            Some(iter) => {
                pin!(self.construct(Plan::Ready(Input::Iterable(iter), Mode::Async))).await
            }
            None => pin!(self.indexed(Mode::Async)).await,
        }
    }

    pub async fn proceed(
        &mut self,
        resume: Resume,
        result: Result<Value, Value>,
    ) -> Result<Operation, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let (Ok(value) | Err(value)) = result;
        self.heap.check_value(value)?;
        if result.is_err() && !matches!(resume.0, Phase::Iterate(..)) {
            let thrown = BuiltinStep::Throw(value);
            if let Phase::Map(cursor) | Phase::Mapped(cursor) | Phase::Define(cursor, _) = resume.0
            {
                return self.fail(cursor, thrown);
            }
            return Ok(Operation::Run(Step::Complete(thrown)));
        }
        let (cursor, item) = match resume.0 {
            Phase::Method => return pin!(self.method(value)).await,
            Phase::Length(items, mode, next) => {
                let step = pin!(jillclimb_array_length::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    result
                ))
                .await?;
                return pin!(self.length(items, mode, step)).await;
            }
            Phase::Construct(input) => return pin!(self.created(input, value)).await,
            Phase::Open(target, next) => {
                let progress = next.resume(self.host, self.budget, self.heap, result)?;
                return self.open(target, progress);
            }
            Phase::Iterate(cursor, next, awaiting) => {
                if awaiting && result.is_ok() {
                    let after = Resume(Phase::Iterate(cursor, next, false));
                    return Ok(Operation::Await(value, after));
                }
                // IteratorClose can suppress a new exception. Always pass
                // either completion through the iterator's continuation.
                let progress = next.resume(self.host, self.budget, self.heap, result)?;
                match progress {
                    Progress::Done => return pin!(self.finish(cursor.target, cursor.index)).await,
                    Progress::Step(_) => return cursor.pending(progress),
                    // A sync wrapper already unwrapped its element. A genuine
                    // async iterator supplies its element unchanged.
                    Progress::Value(value) => (cursor, Item::Map(value)),
                    Progress::Opened(_) => return Err(Fault::InvalidState),
                }
            }
            Phase::Get(cursor) => (cursor, Item::Read(value)),
            Phase::Value(cursor) => (cursor, Item::Map(value)),
            Phase::Map(cursor) if cursor.mode == Mode::Async => {
                return Ok(Operation::Await(value, Resume(Phase::Mapped(cursor))));
            }
            Phase::Map(cursor) | Phase::Mapped(cursor) => (cursor, Item::Write(value)),
            Phase::Define(cursor, write) => {
                if !write.accepted(value)? {
                    return self.fail(cursor, TYPE_ERROR);
                }
                (cursor.advanced()?, Item::Next)
            }
            Phase::Finish(target, write) => {
                return Ok(Operation::Run(if write.accepted(value)? {
                    returned(target)
                } else {
                    Step::Complete(TYPE_ERROR)
                }));
            }
        };
        pin!(self.copy(cursor, item)).await
    }

    fn callable(&self, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>> {
        if let Value::Object(id) = value
            && self.heap.kind(id)?.is_callable()
        {
            return Ok(Some(id));
        }
        Ok(None)
    }

    async fn method(&mut self, method: Value) -> Result<Operation, Fault<H::Error>> {
        if !matches!(method, Value::Undefined | Value::Null) {
            let Some(callee) = self.callable(method)? else {
                return Ok(Operation::Run(Step::Complete(TYPE_ERROR)));
            };
            return pin!(self.construct(Plan::Method(callee))).await;
        }
        pin!(self.indexed(Mode::Sync)).await
    }

    async fn indexed(&mut self, mode: Mode) -> Result<Operation, Fault<H::Error>> {
        let mut items = Receiver::new(self.call.arg(0)).ok_or(Fault::InvalidState)?;
        let step = pin!(jillclimb_array_length::of(
            self.host,
            self.budget,
            self.heap,
            &mut items
        ))
        .await?;
        pin!(self.length(items, mode, step)).await
    }

    async fn length(
        &mut self,
        items: Receiver,
        mode: Mode,
        step: jillclimb_array_length::Step,
    ) -> Result<Operation, Fault<H::Error>> {
        match step {
            jillclimb_array_length::Step::Invoke(step) => {
                Ok(Operation::Run(step.map_resume(|next| {
                    Resume(Phase::Length(items, mode, next))
                })))
            }
            jillclimb_array_length::Step::Length(length) => {
                pin!(self.construct(Plan::Ready(Input::Indexed(items, length), mode))).await
            }
        }
    }

    async fn construct(&mut self, input: Plan) -> Result<Operation, Fault<H::Error>> {
        let length = match input {
            Plan::Ready(Input::Arguments(length) | Input::Indexed(_, length), _) => Some(length),
            Plan::Ready(Input::Iterable(_), _) | Plan::Method(_) => None,
        };
        if let Value::Object(callee) = self.call.receiver
            && callee != self.heap.intrinsic(Intrinsic::Array)?
            && (self.is_constructor)(self.budget, self.heap, callee)?
        {
            let args = match length {
                None => Arguments::None,
                Some(n) => Arguments::One(Value::Number(n.number())),
            };
            return Ok(Operation::Run(Step::Forward {
                callee,
                receiver: Value::Undefined,
                new_target: Some(callee),
                args: Source::Values(args),
                resume: Resume(Phase::Construct(input)),
            }));
        }
        if let Plan::Ready(Input::Arguments(_), _) = input {
            let proto = self.heap.intrinsic(Intrinsic::ArrayPrototype)?;
            let done = pin!(jillclimb_array_species::array_from_values(
                self.host,
                self.budget,
                self.heap,
                self.call.args,
                proto
            ))
            .await?;
            return Ok(Operation::Run(Step::Complete(done)));
        }
        let size = length.map_or(0, Length::get);
        let done = pin!(jillclimb_array_species::array_create(
            self.host,
            self.budget,
            self.heap,
            size,
            None
        ))
        .await?;
        let BuiltinStep::Return(target) = done else {
            return Ok(Operation::Run(Step::Complete(done)));
        };
        pin!(self.created(input, target)).await
    }

    async fn created(&mut self, input: Plan, value: Value) -> Result<Operation, Fault<H::Error>> {
        let Value::Object(target) = value else {
            return Err(Fault::InvalidState);
        };
        let (input, mode) = match input {
            Plan::Method(method) => {
                // Use the method captured before construction.
                let progress = Record::from_method(
                    self.host,
                    self.budget,
                    self.heap,
                    self.call.arg(0),
                    Value::Object(method),
                )?;
                return self.open(target, progress);
            }
            Plan::Ready(input, mode) => (input, mode),
        };
        let index = Length::new(0).ok_or(Fault::InvalidState)?;
        pin!(self.copy(
            Cursor {
                target,
                input,
                mode,
                index
            },
            Item::Next
        ))
        .await
    }

    fn open(&mut self, target: ObjectId, progress: Progress) -> Result<Operation, Fault<H::Error>> {
        match progress {
            Progress::Step(step) => Ok(Operation::Run(
                step.map_resume(|next| Resume(Phase::Open(target, next))),
            )),
            Progress::Opened(record) => {
                let index = Length::new(0).ok_or(Fault::InvalidState)?;
                let cursor = Cursor {
                    target,
                    index,
                    input: Input::Iterable(record),
                    mode: Mode::Sync,
                };
                self.next(cursor, record)
            }
            Progress::Value(_) | Progress::Done => Err(Fault::InvalidState),
        }
    }

    fn next(&mut self, cursor: Cursor, record: Record) -> Result<Operation, Fault<H::Error>> {
        if cursor.index == Length::MAX {
            return self.fail(cursor, TYPE_ERROR);
        }
        let progress = record.step(self.host, self.budget, self.heap)?;
        cursor.pending(progress)
    }

    async fn copy(
        &mut self,
        mut cursor: Cursor,
        mut item: Item,
    ) -> Result<Operation, Fault<H::Error>> {
        loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let index = cursor.index.get();
            if let Item::Next = item {
                item = match cursor.input {
                    Input::Iterable(record) => return self.next(cursor, record),
                    Input::Indexed(_, end) | Input::Arguments(end) if index >= end.get() => {
                        return pin!(self.finish(cursor.target, end)).await;
                    }
                    Input::Arguments(_) => {
                        Item::Write(*self.call.args.get(index).ok_or(Fault::InvalidState)?)
                    }
                    Input::Indexed(mut source, end) => {
                        let mut digits = [0; 20];
                        let name = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
                        let step =
                            pin!(source.get(self.host, self.budget, self.heap, name)).await?;
                        cursor.input = Input::Indexed(source, end);
                        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                            return Ok(Operation::Run(
                                step.map_resume(|()| Resume(Phase::Get(cursor))),
                            ));
                        };
                        Item::Read(value)
                    }
                };
            }
            let value = match item {
                Item::Read(value) if cursor.mode == Mode::Async => {
                    return Ok(Operation::Await(value, Resume(Phase::Value(cursor))));
                }
                Item::Read(value) | Item::Map(value) => {
                    if let Value::Object(callee) = self.call.arg(1) {
                        return Ok(Operation::Run(Step::Call {
                            callee,
                            receiver: self.call.arg(2),
                            args: Arguments::Two([value, Value::Number(cursor.index.number())]),
                            resume: Resume(Phase::Map(cursor)),
                        }));
                    }
                    value
                }
                Item::Write(value) => value,
                Item::Next => return Err(Fault::InvalidState),
            };
            let write = pin!(jillclimb_array_write::begin(
                self.host,
                self.budget,
                self.heap,
                cursor.target,
                index,
                Action::Define(value)
            ))
            .await?;
            if let Some(step) = write {
                if let CallStep::Complete(error) = step {
                    return self.fail(cursor, error);
                }
                return Ok(Operation::Run(
                    step.map_resume(|write| Resume(Phase::Define(cursor, write))),
                ));
            }
            cursor = cursor.advanced()?;
            item = Item::Next;
        }
    }

    fn fail(&mut self, cursor: Cursor, error: BuiltinStep) -> Result<Operation, Fault<H::Error>> {
        let Input::Iterable(record) = cursor.input else {
            return Ok(Operation::Run(Step::Complete(error)));
        };
        let progress = record.close(self.host, self.budget, self.heap, error)?;
        cursor.pending(progress)
    }

    async fn finish(
        &mut self,
        target: ObjectId,
        length: Length,
    ) -> Result<Operation, Fault<H::Error>> {
        let step = pin!(jillclimb_array_write::length(
            self.host,
            self.budget,
            self.heap,
            target,
            length
        ))
        .await?;
        Ok(Operation::Run(if let Some(step) = step {
            step.map_resume(|write| Resume(Phase::Finish(target, write)))
        } else {
            returned(target)
        }))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    /// Project the parts of a factory that can survive an await.
    pub fn parked(self) -> Option<Parked> {
        let (cursor, point) = if let Phase::Iterate(cursor, next, false) = self.0 {
            let Input::Iterable(record) = cursor.input else {
                return None;
            };
            (cursor, AwaitPoint::Iterator(record, next.parked()?))
        } else if let Phase::Value(cursor) | Phase::Mapped(cursor) = self.0 {
            let mapped = matches!(self.0, Phase::Mapped(_));
            let point = match cursor.input {
                Input::Indexed(source, length) => AwaitPoint::Indexed {
                    source,
                    length,
                    mapped,
                },
                Input::Iterable(record) if mapped => AwaitPoint::Mapped(record),
                Input::Arguments(_) | Input::Iterable(_) => return None,
            };
            (cursor, point)
        } else {
            return None;
        };
        if cursor.mode != Mode::Async {
            return None;
        }
        Some(Parked {
            target: cursor.target,
            index: cursor.index,
            point,
        })
    }
}

/// The target and captured input of an async copy. All other factory
/// states must complete or call a guest before the VM can park them.
#[derive(Clone, Copy, Debug)]
pub struct Parked {
    pub target: ObjectId,
    pub index: Length,
    pub point: AwaitPoint,
}

impl Parked {
    pub fn resume(self) -> Option<Resume> {
        let input = match self.point {
            AwaitPoint::Indexed { source, length, .. } => {
                if self.index.get() >= length.get() {
                    return None;
                }
                Input::Indexed(source, length)
            }
            AwaitPoint::Iterator(record, _) | AwaitPoint::Mapped(record) => {
                record.next_method()?;
                // At the safe-integer ceiling the next iteration can
                // only close with a TypeError.
                if self.index == Length::MAX
                    && !matches!(
                        self.point,
                        AwaitPoint::Iterator(_, Await::Close(TYPE_ERROR))
                    )
                {
                    return None;
                }
                Input::Iterable(record)
            }
        };
        let cursor = Cursor {
            target: self.target,
            index: self.index,
            input,
            mode: Mode::Async,
        };
        let phase = match self.point {
            AwaitPoint::Indexed { mapped: false, .. } => Phase::Value(cursor),
            AwaitPoint::Indexed { mapped: true, .. } | AwaitPoint::Mapped(_) => {
                Phase::Mapped(cursor)
            }
            AwaitPoint::Iterator(_, next) => Phase::Iterate(cursor, next.resume(), false),
        };
        Some(Resume(phase))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum AwaitPoint {
    Indexed {
        source: Receiver,
        length: Length,
        mapped: bool,
    },
    Iterator(Record, Await),
    Mapped(Record),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Method,
    Length(Receiver, Mode, jillclimb_array_length::Resume),
    Construct(Plan),
    Open(ObjectId, jillclimb_iterator_record::Resume),
    Iterate(Cursor, jillclimb_iterator_record::Resume, bool),
    Get(Cursor),
    Value(Cursor),
    Map(Cursor),
    Mapped(Cursor),
    Define(Cursor, jillclimb_array_write::Resume),
    Finish(ObjectId, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    target: ObjectId,
    index: Length,
    input: Input,
    mode: Mode,
}

impl Cursor {
    fn advanced<E>(mut self) -> Result<Self, Fault<E>> {
        self.index = self
            .index
            .get()
            .checked_add(1)
            .and_then(Length::new)
            .ok_or(Fault::Overflow)?;
        Ok(self)
    }

    fn pending<E>(self, progress: Progress) -> Result<Operation, Fault<E>> {
        let Progress::Step(step) = progress else {
            return Err(Fault::InvalidState);
        };
        Ok(Operation::Run(step.map_resume(|next| {
            let awaiting = self.mode == Mode::Async && next.awaits_result();
            Resume(Phase::Iterate(self, next, awaiting))
        })))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Sync,
    Async,
}

/// Only Array.from defers opening the iterator until after construction.
#[derive(Clone, Copy, Debug)]
enum Plan {
    Method(ObjectId),
    Ready(Input, Mode),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Arguments(Length),
    Indexed(Receiver, Length),
    Iterable(Record),
}

enum Item {
    Next,
    Read(Value),
    Map(Value),
    Write(Value),
}

const fn returned(target: ObjectId) -> Step {
    Step::Complete(BuiltinStep::Return(Value::Object(target)))
}
