//! Array factories. Only Array.of reads the variadic VM argument window
//! after a callback. Array.from and Array.fromAsync keep their original inputs.
#![no_std]

use core::pin::pin;

use jillclimb_array_write::Action;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, PendingGetter, index_units};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_iterator_record::{Acquisition, Progress, Record};
use jillclimb_jobs::AwaitOutput;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

type Step = CallStep<Phase>;

/// Factories can call or await. Only the outer async builtin can
/// settle a promise or return it to the caller.
#[derive(Debug)]
pub enum Operation<R: Copy = AsyncResume> {
    Run(CallStep<R>),
    Await(Value, R),
}

impl<R: Copy> Operation<R> {
    const fn synchronous<E>(self) -> Result<CallStep<R>, Fault<E>> {
        match self {
            Self::Run(step) => Ok(step),
            Self::Await(..) => Err(Fault::InvalidState),
        }
    }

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

#[derive(Clone, Copy, Debug)]
pub enum Method {
    From,
    Of,
}

/// The host and realm are borrowed only for the duration of one native step.
pub struct Factory<'a, H: HeapHost, C> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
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
        is_constructor: C,
    ) -> Self {
        Self {
            host,
            budget,
            heap,
            is_constructor,
        }
    }

    pub async fn begin(
        &mut self,
        method: Method,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        self.heap.check_payer(self.budget)?;
        self.budget.charge_fuel(self.host, 1).await?;
        if call.new_target.is_some() {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        let constructor = candidate(call.receiver);
        match method {
            Method::From => {}
            Method::Of => {
                let length = Length::new(call.args.len()).ok_or(Fault::Overflow)?;
                let mut engine = self.engine(Mapping::Absent, call.args);
                let step = pin!(engine.construct(
                    constructor,
                    Plan::Ready(Input::Arguments(length), Mode::Sync)
                ))
                .await?;
                return engine.save(&step)?.synchronous();
            }
        }
        let Some(mapping) = Mapping::parse(self.heap, call.args)? else {
            return Ok(CallStep::Complete(TYPE_ERROR));
        };
        let items = call.arg(0);
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Iterator)?);
        let step = pin!(jillclimb_proxy_trap::read_key_v(
            self.host,
            self.budget,
            self.heap,
            items,
            key
        ))
        .await?;
        let mut engine = self.engine(mapping, &[]);
        let step = if let CallStep::Complete(BuiltinStep::Return(method)) = step {
            pin!(engine.method(constructor, items, method)).await?
        } else {
            Operation::Run(step.map_resume(|()| Phase::Method(constructor, items)))
        };
        engine.save(&step)?.synchronous()
    }

    pub async fn resume(
        &mut self,
        resume: Resume,
        args: &[Value],
        result: Result<Value, Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        pin!(self.advance(resume, args, result))
            .await?
            .synchronous()
    }

    /// The iterator's next method is captured before constructing the target.
    pub async fn start_async(
        &mut self,
        inputs: Inputs,
        record: Option<Record>,
        output: AwaitOutput,
    ) -> Result<Operation, Fault<H::Error>> {
        self.heap.check_payer(self.budget)?;
        self.heap.await_callbacks(output)?;
        let source = inputs.0.enter(self.heap)?;
        let mut engine = self.engine(source.mapper, &[]);
        let step = match record {
            Some(iter) => {
                pin!(engine.construct(
                    source.constructor,
                    Plan::Ready(Input::Iterable(iter), Mode::Async)
                ))
                .await?
            }
            None => pin!(engine.indexed(source.constructor, source.items, Mode::Async)).await?,
        };
        Ok(step.map_resume(|phase| AsyncResume {
            phase,
            mapper: source.mapper,
            output,
        }))
    }

    pub async fn proceed(
        &mut self,
        resume: AsyncResume,
        result: Result<Value, Value>,
    ) -> Result<Operation, Fault<H::Error>> {
        self.heap.await_callbacks(resume.output)?;
        let mut engine = self.engine(resume.mapper, &[]);
        let step = pin!(engine.proceed(resume.phase, result)).await?;
        Ok(step.map_resume(|phase| AsyncResume { phase, ..resume }))
    }

    async fn advance(
        &mut self,
        resume: Resume,
        args: &[Value],
        result: Result<Value, Value>,
    ) -> Result<Operation<Resume>, Fault<H::Error>> {
        let saved = resume.0.enter(self.heap)?;
        if let Some(length) = saved.next.arguments()
            && args.len() != length.get()
        {
            return Err(Fault::InvalidState);
        }
        let mut engine = self.engine(saved.mapper, args);
        let step = pin!(engine.proceed(saved.next, result)).await?;
        engine.save(&step)
    }

    const fn engine<'b>(&'b mut self, mapper: Mapping, args: &'b [Value]) -> Engine<'b, H, C> {
        Engine {
            host: self.host,
            budget: self.budget,
            heap: self.heap,
            mapper,
            args,
            is_constructor: &self.is_constructor,
        }
    }
}

struct Engine<'a, H: HeapHost, C> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    args: &'a [Value],
    mapper: Mapping,
    is_constructor: &'a C,
}

impl<H, C> Engine<'_, H, C>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    fn save(&mut self, step: &Operation<Phase>) -> Result<Operation<Resume>, Fault<H::Error>> {
        let mut capture = |next| {
            self.heap
                .suspend_getter(Saved {
                    next,
                    mapper: self.mapper,
                })
                .map(Resume)
        };
        Ok(match *step {
            Operation::Run(call) => Operation::Run(call.try_map_resume(capture)?),
            Operation::Await(value, next) => Operation::Await(value, capture(next)?),
        })
    }

    async fn proceed(
        &mut self,
        resume: Phase,
        result: Result<Value, Value>,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        self.heap.check_payer(self.budget)?;
        self.budget.charge_fuel(self.host, 1).await?;
        let (Ok(value) | Err(value)) = result;
        self.heap.check_value(value)?;
        if result.is_err() && !matches!(resume, Phase::Iterate(..) | Phase::Close(..)) {
            let thrown = BuiltinStep::Throw(value);
            if let Phase::Map(cursor) | Phase::Mapped(cursor) | Phase::Define(cursor, _) = resume {
                return self.fail(cursor, thrown);
            }
            return Ok(Operation::Run(Step::Complete(thrown)));
        }
        let (cursor, item) = match resume {
            Phase::Method(constructor, items) => {
                return pin!(self.method(constructor, items, value)).await;
            }
            Phase::Length(constructor, items, mode, next) => {
                let step = pin!(jillclimb_array_length::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    result
                ))
                .await?;
                return pin!(self.length(constructor, items, mode, step)).await;
            }
            Phase::Construct(input) => return pin!(self.created(input, value)).await,
            Phase::Open(target, next) => {
                let progress = next.resume(self.host, self.budget, self.heap, result)?;
                return self.open(target, progress);
            }
            Phase::Close(cursor, next, awaiting) => {
                if awaiting && result.is_ok() {
                    let after = Phase::Close(cursor, next, false);
                    return Ok(Operation::Await(value, after));
                }
                // The original throw takes precedence even when return rejects.
                let step = next.resume(self.host, self.budget, self.heap, result)?;
                return Ok(cursor.closing(step));
            }
            Phase::Iterate(cursor, next, awaiting) => {
                if awaiting && result.is_ok() {
                    let after = Phase::Iterate(cursor, next, false);
                    return Ok(Operation::Await(value, after));
                }
                let progress = next.resume(self.host, self.budget, self.heap, result)?;
                match progress {
                    Progress::Done => return pin!(self.finish(cursor.target, cursor.index)).await,
                    Progress::Step(step) => return Ok(cursor.pending(step)),
                    // A sync wrapper already unwrapped its element. A genuine
                    // async iterator supplies its element unchanged.
                    Progress::Value(value) => (cursor, Item::Map(value)),
                }
            }
            Phase::Get(cursor) => (cursor, Item::Read(value)),
            Phase::Value(cursor) => (cursor, Item::Map(value)),
            Phase::Map(cursor) if cursor.mode == Mode::Async => {
                return Ok(Operation::Await(value, Phase::Mapped(cursor)));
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

    async fn method(
        &mut self,
        constructor: Option<ObjectId>,
        items: Value,
        method: Value,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        if !matches!(method, Value::Undefined | Value::Null) {
            let Some(callee) = self.callable(method)? else {
                return Ok(Operation::Run(Step::Complete(TYPE_ERROR)));
            };
            return pin!(self.construct(constructor, Plan::Method(callee, items))).await;
        }
        pin!(self.indexed(constructor, items, Mode::Sync)).await
    }

    async fn indexed(
        &mut self,
        constructor: Option<ObjectId>,
        source: Value,
        mode: Mode,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        let mut items = Receiver::new(source).ok_or(Fault::InvalidState)?;
        let step = pin!(jillclimb_array_length::of(
            self.host,
            self.budget,
            self.heap,
            &mut items
        ))
        .await?;
        pin!(self.length(constructor, items, mode, step)).await
    }

    async fn length(
        &mut self,
        constructor: Option<ObjectId>,
        items: Receiver,
        mode: Mode,
        step: jillclimb_array_length::Step,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        match step {
            jillclimb_array_length::Step::Invoke(step) => {
                Ok(Operation::Run(step.map_resume(|next| {
                    Phase::Length(constructor, items, mode, next)
                })))
            }
            jillclimb_array_length::Step::Length(length) => {
                pin!(self.construct(
                    constructor,
                    Plan::Ready(Input::Indexed(items, length), mode)
                ))
                .await
            }
        }
    }

    async fn construct(
        &mut self,
        constructor: Option<ObjectId>,
        input: Plan,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        let length = match input {
            Plan::Ready(Input::Arguments(length) | Input::Indexed(_, length), _) => Some(length),
            Plan::Ready(Input::Iterable(_), _) | Plan::Method(..) => None,
        };
        if let Some(callee) = constructor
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
                resume: Phase::Construct(input),
            }));
        }
        if let Plan::Ready(Input::Arguments(_), _) = input {
            let proto = self.heap.intrinsic(Intrinsic::ArrayPrototype)?;
            let done = pin!(jillclimb_array_species::array_from_values(
                self.host,
                self.budget,
                self.heap,
                self.args,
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

    async fn created(
        &mut self,
        input: Plan,
        value: Value,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        let Value::Object(target) = value else {
            return Err(Fault::InvalidState);
        };
        let (input, mode) = match input {
            Plan::Method(method, items) => {
                // Use the method captured before construction.
                let progress = Record::from_method(
                    self.host,
                    self.budget,
                    self.heap,
                    items,
                    Value::Object(method),
                )?;
                return self.open(target, Acquisition::Step(progress));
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

    fn open(
        &mut self,
        target: ObjectId,
        progress: Acquisition,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        match progress {
            Acquisition::Step(step) => Ok(Operation::Run(
                step.map_resume(|next| Phase::Open(target, next)),
            )),
            Acquisition::Opened(record) => {
                let index = Length::new(0).ok_or(Fault::InvalidState)?;
                let cursor = Cursor {
                    target,
                    index,
                    input: Input::Iterable(record),
                    mode: Mode::Sync,
                };
                self.next(cursor, record)
            }
        }
    }

    fn next(
        &mut self,
        cursor: Cursor,
        record: Record,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        if cursor.index == Length::MAX {
            return self.fail(cursor, TYPE_ERROR);
        }
        let progress = record.step(self.host, self.budget, self.heap)?;
        Ok(cursor.pending(progress))
    }

    async fn copy(
        &mut self,
        mut cursor: Cursor,
        mut item: Item,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        loop {
            self.budget.charge_fuel(self.host, 1).await?;
            let index = cursor.index.get();
            if let Item::Next = item {
                item = match cursor.input {
                    Input::Iterable(record) => return self.next(cursor, record),
                    Input::Indexed(_, end) | Input::Arguments(end) if index >= end.get() => {
                        return pin!(self.finish(cursor.target, end)).await;
                    }
                    Input::Arguments(_) => {
                        Item::Write(*self.args.get(index).ok_or(Fault::InvalidState)?)
                    }
                    Input::Indexed(mut source, end) => {
                        let mut digits = [0; 20];
                        let name = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
                        let step =
                            pin!(source.get(self.host, self.budget, self.heap, name)).await?;
                        cursor.input = Input::Indexed(source, end);
                        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                            return Ok(Operation::Run(step.map_resume(|()| Phase::Get(cursor))));
                        };
                        Item::Read(value)
                    }
                };
            }
            let value = match item {
                Item::Read(value) if cursor.mode == Mode::Async => {
                    return Ok(Operation::Await(value, Phase::Value(cursor)));
                }
                Item::Read(value) | Item::Map(value) => {
                    if let Mapping::Present { callee, receiver } = self.mapper {
                        return Ok(Operation::Run(Step::Call {
                            callee,
                            receiver,
                            args: Arguments::Two([value, Value::Number(cursor.index.number())]),
                            resume: Phase::Map(cursor),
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
                    step.map_resume(|write| Phase::Define(cursor, write)),
                ));
            }
            cursor = cursor.advanced()?;
            item = Item::Next;
        }
    }

    fn fail(
        &mut self,
        cursor: Cursor,
        error: BuiltinStep,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        let Input::Iterable(record) = cursor.input else {
            return Ok(Operation::Run(Step::Complete(error)));
        };
        let step = record.close(self.host, self.budget, self.heap, error)?;
        Ok(cursor.closing(step))
    }

    async fn finish(
        &mut self,
        target: ObjectId,
        length: Length,
    ) -> Result<Operation<Phase>, Fault<H::Error>> {
        let step = pin!(jillclimb_array_write::length(
            self.host,
            self.budget,
            self.heap,
            target,
            length
        ))
        .await?;
        Ok(Operation::Run(if let Some(step) = step {
            step.map_resume(|write| Phase::Finish(target, write))
        } else {
            returned(target)
        }))
    }
}

/// Inputs kept while the async protocol retrieves the iterator.
#[derive(Clone, Copy, Debug)]
pub struct Inputs(PendingGetter<Operands>);

impl Inputs {
    pub fn new<H>(heap: &mut Heap<H>, call: Call<'_>) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if call.new_target.is_some() {
            return Ok(None);
        }
        let Some(mapper) = Mapping::parse(heap, call.args)? else {
            return Ok(None);
        };
        let source = Operands {
            constructor: candidate(call.receiver),
            items: call.arg(0),
            mapper,
        };
        Ok(Some(Self(heap.suspend_getter(source)?)))
    }

    pub fn items<H>(self, heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(self.0.enter(heap)?.items)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Saved>);

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        self.0.enter(heap).is_ok_and(
            |saved| matches!(saved.next, Phase::Close(_, next, _) if next.preserves_throw()),
        )
    }
}

/// Only asynchronous copies have an await point to restore.
#[derive(Clone, Copy, Debug)]
pub struct AsyncResume {
    phase: Phase,
    mapper: Mapping,
    output: AwaitOutput,
}

impl AsyncResume {
    /// Retain the mapper and output identity across relocation. Rebuild
    /// only the factory phases that can park in a native frame.
    pub fn gc_parked(mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result<Self> {
        self.output.gc(gc)?;
        let mut parked = self.phase.parked(self.output).ok_or(Fault::InvalidState)?;
        parked.target = gc.object(parked.target)?;
        match &mut parked.point {
            AwaitPoint::Indexed { source, .. } => {
                *source = Receiver::new(gc.value(source.value())?).ok_or(Fault::InvalidState)?;
            }
            AwaitPoint::Iterator(capture, after) => {
                capture.iterator = gc.object(capture.iterator)?;
                capture.next = gc.object(capture.next)?;
                if let After::CloseThrow(reason) = after {
                    *reason = gc.value(*reason)?;
                }
            }
        }
        if let Mapping::Present { callee, receiver } = &mut self.mapper {
            *callee = gc.object(*callee)?;
            *receiver = gc.value(*receiver)?;
        }
        self.phase = parked.next();
        Ok(self)
    }

    pub fn parked<H>(self, heap: &Heap<H>) -> Result<Option<Parked>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.await_callbacks(self.output)?;
        Ok(self.phase.parked(self.output))
    }
}

#[derive(Clone, Copy, Debug)]
struct Saved {
    next: Phase,
    mapper: Mapping,
}

#[derive(Clone, Copy, Debug)]
struct Operands {
    constructor: Option<ObjectId>,
    items: Value,
    mapper: Mapping,
}

#[derive(Clone, Copy, Debug)]
enum Mapping {
    Absent,
    Present { callee: ObjectId, receiver: Value },
}

impl Mapping {
    fn parse<H>(heap: &Heap<H>, args: &[Value]) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mapper = args.get(1).copied().unwrap_or_default();
        if matches!(mapper, Value::Undefined) {
            return Ok(Some(Self::Absent));
        }
        if let Value::Object(callee) = mapper
            && heap.kind(callee)?.is_callable()
        {
            let receiver = args.get(2).copied().unwrap_or_default();
            return Ok(Some(Self::Present { callee, receiver }));
        }
        Ok(None)
    }
}

/// The target and captured input of an async copy. All other factory
/// states must complete or call a guest before the VM can park them.
#[derive(Clone, Copy, Debug)]
pub struct Parked {
    output: AwaitOutput,
    target: ObjectId,
    index: Length,
    point: AwaitPoint,
}

impl Parked {
    /// Check local reachability before admitting a parked copy. The
    /// snapshot reader still checks ownership, callability and arguments.
    pub fn new(
        target: ObjectId,
        index: Length,
        point: AwaitPoint,
        output: AwaitOutput,
    ) -> Option<Self> {
        match point {
            AwaitPoint::Indexed { length, .. } => {
                if index.get() >= length.get() {
                    return None;
                }
            }
            AwaitPoint::Iterator(_, after) => {
                // At the safe-integer ceiling the next iteration can
                // only close with a TypeError.
                if !matches!(after, After::CloseType) && index == Length::MAX {
                    return None;
                }
            }
        }
        Some(Self {
            output,
            target,
            index,
            point,
        })
    }

    pub const fn output(self) -> AwaitOutput {
        self.output
    }

    pub const fn target(self) -> ObjectId {
        self.target
    }
    pub const fn index(self) -> Length {
        self.index
    }
    pub const fn point(self) -> AwaitPoint {
        self.point
    }

    /// Restore the mapper from the frame's argument slots. An await of
    /// its return value is unreachable if the call had no mapper.
    pub fn resume<H>(self, heap: &Heap<H>, args: &[Value]) -> Result<AsyncResume, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.await_callbacks(self.output)?;
        let mapper = Mapping::parse(heap, args)?.ok_or(Fault::InvalidState)?;
        if matches!(mapper, Mapping::Absent)
            && matches!(
                self.point,
                AwaitPoint::Iterator(_, After::Mapped) | AwaitPoint::Indexed { mapped: true, .. }
            )
        {
            return Err(Fault::InvalidState);
        }
        Ok(AsyncResume {
            phase: self.next(),
            mapper,
            output: self.output,
        })
    }

    const fn next(self) -> Phase {
        let input = match self.point {
            AwaitPoint::Indexed { source, length, .. } => Input::Indexed(source, length),
            AwaitPoint::Iterator(capture, _) => {
                Input::Iterable(Record::captured(capture.iterator, Some(capture.next)))
            }
        };
        let cursor = Cursor {
            target: self.target,
            index: self.index,
            input,
            mode: Mode::Async,
        };
        match self.point {
            AwaitPoint::Indexed { mapped: false, .. } => Phase::Value(cursor),
            AwaitPoint::Indexed { mapped: true, .. } | AwaitPoint::Iterator(_, After::Mapped) => {
                Phase::Mapped(cursor)
            }
            AwaitPoint::Iterator(_, After::Next) => Phase::Iterate(
                cursor,
                jillclimb_iterator_record::Resume::after_next(),
                false,
            ),
            AwaitPoint::Iterator(_, After::CloseType) => cursor.after_return(TYPE_ERROR),
            AwaitPoint::Iterator(_, After::CloseReference) => {
                cursor.after_return(BuiltinStep::Error(ErrorKind::Reference))
            }
            AwaitPoint::Iterator(_, After::CloseThrow(reason)) => {
                cursor.after_return(BuiltinStep::Throw(reason))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum AwaitPoint {
    Indexed {
        source: Receiver,
        length: Length,
        mapped: bool,
    },
    Iterator(Captured, After),
}

/// A parked iterable copy has already called its captured next method.
#[derive(Clone, Copy, Debug)]
pub struct Captured {
    pub iterator: ObjectId,
    pub next: ObjectId,
}

impl Captured {
    fn new(record: Record) -> Option<Self> {
        Some(Self {
            iterator: record.iterator(),
            next: record.next_method()?,
        })
    }
}

/// Only these abrupt completions can lead to an awaited return method.
#[derive(Clone, Copy, Debug)]
pub enum After {
    Next,
    Mapped,
    CloseType,
    CloseReference,
    CloseThrow(Value),
}

impl After {
    const fn closing(failure: BuiltinStep) -> Option<Self> {
        match failure {
            BuiltinStep::Error(ErrorKind::Type) => Some(Self::CloseType),
            BuiltinStep::Error(ErrorKind::Reference) => Some(Self::CloseReference),
            BuiltinStep::Throw(reason) => Some(Self::CloseThrow(reason)),
            BuiltinStep::Error(_) | BuiltinStep::Return(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Method(Option<ObjectId>, Value),
    Length(
        Option<ObjectId>,
        Receiver,
        Mode,
        jillclimb_array_length::Resume,
    ),
    Construct(Plan),
    Open(ObjectId, jillclimb_iterator_record::Opening),
    Iterate(Cursor, jillclimb_iterator_record::Resume, bool),
    Close(Cursor, jillclimb_iterator_record::Closing, bool),
    Get(Cursor),
    Value(Cursor),
    Map(Cursor),
    Mapped(Cursor),
    Define(Cursor, jillclimb_array_write::Resume),
    Finish(ObjectId, jillclimb_array_write::Resume),
}

impl Phase {
    const fn arguments(self) -> Option<Length> {
        if let Self::Construct(Plan::Ready(Input::Arguments(end), _))
        | Self::Define(
            Cursor {
                input: Input::Arguments(end),
                ..
            },
            _,
        ) = self
        {
            Some(end)
        } else {
            None
        }
    }

    /// Project the parts of a factory that can survive an await.
    fn parked(self, output: AwaitOutput) -> Option<Parked> {
        let (cursor, point) = if let Self::Iterate(cursor, next, false) = self {
            let Input::Iterable(record) = cursor.input else {
                return None;
            };
            if !next.can_park() {
                return None;
            }
            (
                cursor,
                AwaitPoint::Iterator(Captured::new(record)?, After::Next),
            )
        } else if let Self::Close(cursor, next, false) = self {
            let Input::Iterable(record) = cursor.input else {
                return None;
            };
            (
                cursor,
                AwaitPoint::Iterator(Captured::new(record)?, After::closing(next.parked()?)?),
            )
        } else if let Self::Value(cursor) | Self::Mapped(cursor) = self {
            let mapped = matches!(self, Self::Mapped(_));
            let point = match cursor.input {
                Input::Indexed(source, length) => AwaitPoint::Indexed {
                    source,
                    length,
                    mapped,
                },
                Input::Iterable(record) if mapped => {
                    AwaitPoint::Iterator(Captured::new(record)?, After::Mapped)
                }
                Input::Arguments(_) | Input::Iterable(_) => return None,
            };
            (cursor, point)
        } else {
            return None;
        };
        if cursor.mode != Mode::Async {
            return None;
        }
        Parked::new(cursor.target, cursor.index, point, output)
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    target: ObjectId,
    index: Length,
    input: Input,
    mode: Mode,
}

impl Cursor {
    const fn after_return(self, original: BuiltinStep) -> Phase {
        Phase::Close(
            self,
            jillclimb_iterator_record::Closing::after_return(original),
            false,
        )
    }

    fn advanced<E>(mut self) -> Result<Self, Fault<E>> {
        self.index = self
            .index
            .get()
            .checked_add(1)
            .and_then(Length::new)
            .ok_or(Fault::Overflow)?;
        Ok(self)
    }

    fn closing(self, step: CallStep<jillclimb_iterator_record::Closing>) -> Operation<Phase> {
        Operation::Run(step.map_resume(|next| {
            let awaiting = self.mode == Mode::Async && next.parked().is_some();
            Phase::Close(self, next, awaiting)
        }))
    }

    fn pending(self, step: CallStep<jillclimb_iterator_record::Resume>) -> Operation<Phase> {
        Operation::Run(step.map_resume(|next| {
            let awaiting = self.mode == Mode::Async && next.awaits_result();
            Phase::Iterate(self, next, awaiting)
        }))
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
    Method(ObjectId, Value),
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

const fn candidate(receiver: Value) -> Option<ObjectId> {
    if let Value::Object(id) = receiver {
        Some(id)
    } else {
        None
    }
}

const fn returned(target: ObjectId) -> Step {
    Step::Complete(BuiltinStep::Return(Value::Object(target)))
}
