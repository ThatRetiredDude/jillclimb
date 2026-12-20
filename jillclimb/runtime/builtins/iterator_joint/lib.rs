//! ECMA-262 §27.1.3.2. Capture inputs for Iterator.concat, Iterator.zip
//! and Iterator.zipKeyed before atomically publishing the helper.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{
    Heap, HeapHost, JointItem, JointKind, ObjectKind, PendingGetter, PropertyRead, ZipMode,
    snapshot_keys,
};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_iterator_argument::Rejection;
use jillclimb_iterator_record::{Acquisition, Checked, Progress, Protocol, Record};
use jillclimb_key_list::Array;
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Stop};
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const NORMAL: BuiltinStep = BuiltinStep::Return(Value::Undefined);
const WIDTH: usize = 4;

// One native frame row holds a source, method, key and padding value.
type Rows = [[Value; WIDTH]];

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Concat,
    Zip,
    ZipKeyed,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    owner: PendingGetter<Window>,
    pending: Pending,
}

/// Only concat reads the variadic argument window after suspension.
/// Zip and zipKeyed retain the original source in the builder.
#[derive(Clone, Copy, Debug)]
enum Window {
    Concat(usize),
    Captured,
}

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(&self.pending, Pending::Close(_, next) if next.preserves_throw(heap))
            || matches!(&self.pending, Pending::ClosePadding(_, next) if next.preserves_throw())
    }

    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> impl Future<Output = Result<WorkStep<Self>, Fault<H::Error>>>
    where
        H: HeapHost,
    {
        Input::Resume(self).run(host, budget, heap, args, registers, result)
    }
}

enum Input {
    Begin(Method),
    Resume(Resume),
}

impl Input {
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let owner = match &self {
            Self::Begin(Method::Concat) => heap.suspend_getter(Window::Concat(args.len()))?,
            Self::Begin(Method::Zip | Method::ZipKeyed) => heap.suspend_getter(Window::Captured)?,
            Self::Resume(resume) => {
                if let Window::Concat(count) = resume.owner.enter(heap)?
                    && args.len() != count
                {
                    return Err(Fault::InvalidState);
                }
                resume.owner
            }
        };
        let issue = |pending| Resume { owner, pending };
        budget.charge_fuel(host, 1).await?;
        let (rows, rest) = registers.as_chunks_mut::<WIDTH>();
        if !rest.is_empty() {
            return Err(Fault::InvalidState);
        }
        let (mut build, mut action) = match self.entry(host, budget, heap, args, rows, result)? {
            Entry::Build(build, action) => (build, action),
            Entry::Reject(reason) => {
                // No input iterator has been acquired. Charge the rejection
                // transition but do not enter IteratorClose.
                budget.charge_fuel(host, 1).await?;
                let error = pin!(reason.create(host, budget, heap)).await?;
                budget.check(host)?;
                return Ok(complete(BuiltinStep::Throw(Value::Object(error))).map_resume(issue));
            }
            Entry::Close(outer, close) => {
                let step =
                    pin!(close.run(host, budget, heap, |_, i| closing(rows, outer, i))).await?;
                return Ok(WorkStep::Run(
                    step.map_resume(|r| issue(Pending::Close(outer, r))),
                ));
            }
        };
        // Finish synchronous bookkeeping before deeper property reads or
        // storage requests. This bounds the live native stack during polling.
        loop {
            action = match build.run(host, budget, heap, args, rows, action)? {
                Request::Fuel(next) => {
                    budget.enter(host).await?;
                    next
                }
                Request::KeyList(keys) => {
                    let n = match keys {
                        Keys::Ordinary(source) => {
                            pin!(heap.own_key_count_funded(host, budget, source)).await?
                        }
                        Keys::Captured(array) => size(array.length())?,
                    };
                    if n != 0 {
                        return Ok(build.prepare(n, Prepared::Keys(keys))?.map_resume(issue));
                    }
                    Action::Finish
                }
                Request::Keys(keys) => {
                    pin!(keys.save(host, budget, heap, rows)).await?;
                    Action::Input
                }
                Request::Read(field) => {
                    let step = pin!(field.read(host, budget, heap)).await?;
                    match step {
                        CallStep::Complete(BuiltinStep::Return(value)) => {
                            Action::Value(field, value)
                        }
                        CallStep::Complete(error) => Action::Fail(error, None),
                        CallStep::Call { .. } | CallStep::Forward { .. } => {
                            return Ok(WorkStep::Run(
                                step.map_resume(|()| issue(Pending::Getter(build, field))),
                            ));
                        }
                    }
                }
                Request::Open(phase, source) => {
                    let protocol = if phase == Phase::Inner {
                        Protocol::Flattenable
                    } else {
                        Protocol::Iterable
                    };
                    build.checked(phase, protocol.check(host, budget, heap, source)?)
                }
                Request::Finish(outcome) => {
                    let step = pin!(build.finish(host, budget, heap, rows, outcome)).await?;
                    return Ok(step.map_resume(issue));
                }
                Request::Step(step) => return Ok(step.map_resume(issue)),
            };
        }
    }

    fn entry<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        args: &[Value],
        rows: &Rows,
        result: Result<Value, Value>,
    ) -> Result<Entry, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let pending = match self {
            Self::Begin(method) => return Ok(start(method, args)),
            Self::Resume(resume) => resume.pending,
        };
        let (build, action) = match pending {
            Pending::Prepared(build, expected, resume) => {
                if rows.len() != expected || !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                let action = match resume {
                    Prepared::Concat => Action::Input,
                    Prepared::Keys(keys) => Action::Keys(keys),
                    Prepared::Append(record) => Action::Append(record),
                };
                (build, action)
            }
            Pending::Getter(build, field) => {
                let action = match result {
                    Ok(value) => Action::Value(field, value),
                    Err(reason) => Action::Fail(BuiltinStep::Throw(reason), None),
                };
                (build, action)
            }
            Pending::Read(build, lane, pending) => {
                let action = match pending.check(host, budget, heap, result)? {
                    Checked::Ready(progress) => Action::Progress(lane, progress),
                    Checked::Rejected(issue) => Action::Reject(issue, None),
                };
                (build, action)
            }
            Pending::Iterator(build, phase, pending) => {
                let progress = pending.check(host, budget, heap, result)?;
                (build, build.checked(phase, progress))
            }
            Pending::ClosePadding(build, next) => {
                let step = next.resume(host, budget, heap, result)?;
                (build, Action::ClosePadding(step))
            }
            Pending::Close(outer, next) => {
                return Ok(Entry::Close(outer, next.resume(result)));
            }
        };
        Ok(Entry::Build(build, action))
    }
}

enum Entry {
    Reject(Rejection),
    Build(Build, Action),
    Close(Option<ObjectId>, jillclimb_iterator_close::CloseAll),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Prepared(Build, usize, Prepared),
    Getter(Build, Field),
    Iterator(Build, Phase, jillclimb_iterator_record::Opening),
    Read(Build, Lane, jillclimb_iterator_record::Resume),
    ClosePadding(Build, jillclimb_iterator_record::Closing),
    Close(Option<ObjectId>, jillclimb_iterator_close::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Build {
    shape: Shape,
    mode: ZipMode,
    padding: Option<ObjectId>,
    // The outer iterator is replaced by the padding iterator only after
    // input collection has finished.
    outer: Option<Record>,
    count: u32,
    cursor: u32,
}

impl Build {
    const fn kind(self) -> JointKind {
        match self.shape {
            Shape::Concat => JointKind::Concat(None),
            Shape::Zip(_) => JointKind::Zip(self.mode),
            Shape::Keyed(_) => JointKind::Keyed(self.mode),
        }
    }

    fn prepare<E>(self, n: usize, resume: Prepared) -> Result<WorkStep<Pending>, Fault<E>> {
        let slots = n.checked_mul(WIDTH).ok_or(Fault::Overflow)?;
        Ok(WorkStep::Prepare {
            slots,
            resume: Pending::Prepared(self, n, resume),
        })
    }

    fn run<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        rows: &mut Rows,
        mut action: Action,
    ) -> Result<Request, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            if !budget.try_fuel(host).map_err(Stop::fault)? {
                return Ok(Request::Fuel(action));
            }
            // One result slot for transitions carrying a typed host error.
            action = match action {
                Action::Collect => match self.shape {
                    Shape::Concat => {
                        if !args.is_empty() {
                            return self
                                .prepare(args.len(), Prepared::Concat)
                                .map(Request::Step);
                        }
                        Ok(Action::Finish)
                    }
                    Shape::Zip(source) => Ok(Action::Open(Phase::Outer, Value::Object(source))),
                    Shape::Keyed(source) => Keys::collect(heap, source),
                },
                Action::KeyList(keys) => return Ok(Request::KeyList(keys)),
                Action::Keys(keys) => return Ok(Request::Keys(keys)),
                Action::Input => self.input(host, budget, heap, args, rows),
                Action::Read(field) => return Ok(Request::Read(field)),
                Action::Value(field, value) => self.value(host, budget, heap, rows, field, value),
                Action::Open(phase, source) => return Ok(Request::Open(phase, source)),
                Action::ClosePadding(CallStep::Complete(BuiltinStep::Return(_))) => {
                    Ok(Action::Finish)
                }
                Action::ClosePadding(CallStep::Complete(error)) => Ok(Action::Fail(error, None)),
                Action::ClosePadding(step) => {
                    let step = step.map_resume(|r| Pending::ClosePadding(*self, r));
                    return Ok(Request::Step(WorkStep::Run(step)));
                }
                Action::Acquiring(phase, Acquisition::Step(CallStep::Complete(outcome))) => {
                    Ok(Action::Fail(outcome, self.close_outer(phase)))
                }
                Action::Acquiring(phase, Acquisition::Step(step)) => {
                    let step = step.map_resume(|r| Pending::Iterator(*self, phase, r));
                    return Ok(Request::Step(WorkStep::Run(step)));
                }
                Action::Acquiring(Phase::Inner, Acquisition::Opened(record)) => {
                    if matches!(self.shape, Shape::Zip(_)) {
                        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                        return self
                            .prepare(size(count)?, Prepared::Append(record))
                            .map(Request::Step);
                    }
                    Ok(Action::Append(record))
                }
                Action::Acquiring(Phase::Outer, Acquisition::Opened(record)) => {
                    self.outer = Some(record);
                    Ok(Action::Input)
                }
                Action::Acquiring(Phase::Padding, Acquisition::Opened(record)) => {
                    self.outer = Some(record);
                    Ok(Action::Pad)
                }
                Action::Progress(_, Progress::Step(CallStep::Complete(error))) => {
                    Ok(Action::Fail(error, None))
                }
                Action::Progress(lane, Progress::Step(step)) => {
                    let step = step.map_resume(|r| Pending::Read(*self, lane, r));
                    return Ok(Request::Step(WorkStep::Run(step)));
                }
                Action::Progress(Lane::Input, Progress::Done) => {
                    self.outer = None;
                    Ok(Action::Padding)
                }
                Action::Progress(Lane::Input, Progress::Value(source)) => {
                    Ok(Action::Open(Phase::Inner, source))
                }
                Action::Progress(Lane::Pad, Progress::Done) => Ok(Action::Finish),
                Action::Progress(Lane::Pad, Progress::Value(value)) => self.pad_item(rows, value),
                Action::Append(record) => self
                    .append(rows, record.iterator(), record.next_method())
                    .map(|()| Action::Input),
                Action::Padding => {
                    self.cursor = 0;
                    if let Some(padding) = self.padding {
                        if matches!(self.shape, Shape::Keyed(_)) {
                            Ok(Action::Pad)
                        } else {
                            Ok(Action::Open(Phase::Padding, Value::Object(padding)))
                        }
                    } else {
                        Ok(Action::Finish)
                    }
                }
                Action::Pad => self.pad(host, budget, heap, rows),
                Action::Finish => return Ok(Request::Finish(Finish::Publish)),
                Action::Reject(issue, outer) => {
                    return Ok(Request::Finish(Finish::Reject(issue, outer)));
                }
                Action::Fail(error, outer) => {
                    return Ok(Request::Finish(Finish::Fail(error, outer)));
                }
            }?;
        }
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        rows: &Rows,
        outcome: Finish,
    ) -> Result<WorkStep<Pending>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match outcome {
            Finish::Reject(reason, outer) => {
                let error = pin!(reason.create(host, budget, heap)).await?;
                let throw = BuiltinStep::Throw(Value::Object(error));
                pin!(self.fail(host, budget, heap, rows, throw, outer)).await
            }
            Finish::Fail(error, outer) => {
                pin!(self.fail(host, budget, heap, rows, error, outer)).await
            }
            Finish::Publish => {
                let slots = size(self.count)?.checked_add(1).ok_or(Fault::Overflow)?;
                pin!(heap.reserve(host, budget, slots, 0)).await?;
                let id =
                    pin!(
                        heap.create_joint_iterator(host, budget, self.kind(), self.count, |i| {
                            captured(rows, i)
                        })
                    )
                    .await?;
                Ok(complete(BuiltinStep::Return(Value::Object(id))))
            }
        }
    }

    fn checked(self, phase: Phase, checked: Checked<Acquisition>) -> Action {
        match checked {
            Checked::Ready(progress) => Action::Acquiring(phase, progress),
            Checked::Rejected(issue) => Action::Reject(issue, self.close_outer(phase)),
        }
    }

    /// An abrupt inner acquisition closes the still-open outer iterator
    /// after closing the acquired inputs.
    fn close_outer(self, phase: Phase) -> Option<ObjectId> {
        if phase == Phase::Inner {
            self.outer.map(Record::iterator)
        } else {
            None
        }
    }

    async fn fail<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        rows: &Rows,
        error: BuiltinStep,
        outer: Option<ObjectId>,
    ) -> Result<WorkStep<Pending>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.shape == Shape::Concat {
            return Ok(complete(error));
        }
        let count = self
            .count
            .checked_add(u32::from(outer.is_some()))
            .ok_or(Fault::Overflow)?;
        let close = jillclimb_iterator_close::CloseAll::new(count, error);
        let step = pin!(close.run(host, budget, heap, |_, i| closing(rows, outer, i))).await?;
        Ok(WorkStep::Run(step.map_resume(|r| Pending::Close(outer, r))))
    }

    fn input<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        args: &[Value],
        rows: &Rows,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.shape {
            Shape::Concat => {
                let Some(&value) = args.get(size(self.count)?) else {
                    return Ok(Action::Finish);
                };
                let Value::Object(source) = value else {
                    return Ok(Action::Reject(Rejection::Object(value), None));
                };
                Ok(Action::Read(Field::Method(source)))
            }
            Shape::Zip(_) => {
                let record = self.outer.ok_or(Fault::InvalidState)?;
                Ok(Action::Progress(
                    Lane::Input,
                    Progress::Step(record.step(host, budget, heap)?),
                ))
            }
            Shape::Keyed(source) => {
                if size(self.cursor)? == rows.len() {
                    return Ok(Action::Padding);
                }
                let key = read_key(rows, self.cursor)?;
                // Earlier getters may delete keys or alter enumerability.
                if protected(heap.kind(source)?) {
                    return Ok(Action::Read(Field::Enumerability(source, key)));
                }
                match heap.read_own(host, budget, source, key)? {
                    PropertyRead::Uninitialized => {
                        Ok(Action::Fail(BuiltinStep::Error(ErrorKind::Reference), None))
                    }
                    PropertyRead::Present(d) if d.enumerable => {
                        Ok(Action::Read(Field::Input(source, key)))
                    }
                    PropertyRead::Absent | PropertyRead::Present(_) => self.skip(),
                }
            }
        }
    }

    fn skip<E>(&mut self) -> Result<Action, Fault<E>> {
        self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Action::Input)
    }

    fn value<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        rows: &mut Rows,
        field: Field,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match field {
            Field::Mode(options) => {
                let Some(mode) = mode(heap, value)? else {
                    return Ok(Action::Reject(Rejection::Mode(value), None));
                };
                self.mode = mode;
                if mode == ZipMode::Longest {
                    return Ok(Action::Read(Field::Padding(options)));
                }
                Ok(Action::Collect)
            }
            Field::Padding(_) => {
                if let Value::Object(id) = value {
                    self.padding = Some(id);
                } else if !matches!(value, Value::Undefined) {
                    return Ok(Action::Reject(Rejection::Padding(value), None));
                }
                Ok(Action::Collect)
            }
            Field::Method(source) => {
                if let Value::Object(method) = value
                    && heap.kind(method)?.is_callable()
                {
                    self.append(rows, source, Some(method))?;
                    return Ok(Action::Input);
                }
                Ok(Action::Reject(Rejection::Callable(value), None))
            }
            Field::OwnKeys(_) => Ok(Action::KeyList(Keys::Captured(Array::new(heap, value)?))),
            Field::Enumerability(source, key) => {
                if jillclimb_proxy_trap::attributes(host, budget, heap, value)?
                    .is_some_and(|a| a.enumerable)
                {
                    // The value in the reported descriptor need not match [[Get]].
                    Ok(Action::Read(Field::Input(source, key)))
                } else {
                    self.skip()
                }
            }
            Field::Input(..) => {
                if matches!(value, Value::Undefined) {
                    self.skip()
                } else {
                    Ok(Action::Open(Phase::Inner, value))
                }
            }
            Field::PadItem(..) => self.pad_item(rows, value),
        }
    }

    fn append<E>(
        &mut self,
        rows: &mut Rows,
        source: ObjectId,
        method: Option<ObjectId>,
    ) -> Result<(), Fault<E>> {
        let mut key = Value::Undefined;
        if matches!(self.shape, Shape::Keyed(_)) {
            // Compact included keys into the prefix, preserving unread keys.
            if self.count > self.cursor {
                return Err(Fault::InvalidState);
            }
            let [_, _, name, _] = rows.get(size(self.cursor)?).ok_or(Fault::InvalidState)?;
            key = *name;
            self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let item = rows.get_mut(size(self.count)?).ok_or(Fault::InvalidState)?;
        self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        *item = [
            Value::Object(source),
            method.map_or(Value::Undefined, Value::Object),
            key,
            Value::Undefined,
        ];
        Ok(())
    }

    fn pad<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        rows: &Rows,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(record) = self.outer {
            if self.cursor == self.count {
                return Ok(Action::ClosePadding(
                    record.close(host, budget, heap, NORMAL)?,
                ));
            }
            return Ok(Action::Progress(
                Lane::Pad,
                Progress::Step(record.step(host, budget, heap)?),
            ));
        }
        if self.cursor == self.count {
            return Ok(Action::Finish);
        }
        let source = self.padding.ok_or(Fault::InvalidState)?;
        let key = read_key(rows, self.cursor)?;
        Ok(Action::Read(Field::PadItem(source, key)))
    }

    fn pad_item<E>(&mut self, rows: &mut Rows, value: Value) -> Result<Action, Fault<E>> {
        let [_, _, _, padding] = rows
            .get_mut(size(self.cursor)?)
            .ok_or(Fault::InvalidState)?;
        self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
        *padding = value;
        Ok(Action::Pad)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Shape {
    Concat,
    Zip(ObjectId),
    Keyed(ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Prepared {
    Concat,
    Keys(Keys),
    Append(Record),
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Mode(ObjectId),
    Padding(ObjectId),
    Method(ObjectId),
    OwnKeys(ObjectId),
    Enumerability(ObjectId, PropertyKey),
    Input(ObjectId, PropertyKey),
    PadItem(ObjectId, PropertyKey),
}

impl Field {
    async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (source, key) = match self {
            Self::Mode(options) | Self::Padding(options) => {
                let name: &[u16] = if matches!(self, Self::Mode(_)) {
                    &b"mode".map(u16::from)
                } else {
                    &b"padding".map(u16::from)
                };
                return pin!(jillclimb_proxy_trap::read_named(
                    host, budget, heap, options, name
                ))
                .await;
            }
            Self::OwnKeys(source) => {
                return jillclimb_proxy_trap::reflect(heap, source, Reflect::OwnKeys, ());
            }
            Self::Enumerability(source, key) => {
                return jillclimb_proxy_trap::own_attributes(heap, source, key, ());
            }
            Self::Method(source) => {
                let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator)?);
                (source, key)
            }
            Self::Input(source, key) | Self::PadItem(source, key) => (source, key),
        };
        jillclimb_proxy_trap::read_key(host, budget, heap, source, key, Value::Object(source))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Outer,
    Inner,
    Padding,
}

#[derive(Clone, Copy, Debug)]
enum Lane {
    Input,
    Pad,
}

enum Action {
    Collect,
    KeyList(Keys),
    Keys(Keys),
    Input,
    Read(Field),
    Value(Field, Value),
    Open(Phase, Value),
    Acquiring(Phase, Acquisition),
    Progress(Lane, Progress),
    ClosePadding(CallStep<jillclimb_iterator_record::Closing>),
    Append(Record),
    Padding,
    Pad,
    Finish,
    Reject(Rejection, Option<ObjectId>),
    Fail(BuiltinStep, Option<ObjectId>),
}

enum Request {
    Fuel(Action),
    KeyList(Keys),
    Keys(Keys),
    Read(Field),
    Open(Phase, Value),
    Finish(Finish),
    Step(WorkStep<Pending>),
}

enum Finish {
    Fail(BuiltinStep, Option<ObjectId>),
    Publish,
    Reject(Rejection, Option<ObjectId>),
}

#[derive(Clone, Copy, Debug)]
enum Keys {
    Ordinary(ObjectId),
    // Only the original Reflect.ownKeys can supply this dense array.
    // The proxy's own trap result never reaches this path directly.
    Captured(Array),
}

impl Keys {
    fn collect<H>(heap: &Heap<H>, source: ObjectId) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if protected(heap.kind(source)?) {
            Ok(Action::Read(Field::OwnKeys(source)))
        } else {
            Ok(Action::KeyList(Self::Ordinary(source)))
        }
    }

    /// Stage every key before invoking guest code, including keys that
    /// become enumerable later. Never consult the array's prototype.
    async fn save<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        rows: &mut Rows,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Ordinary(source) => {
                let mut keys = pin!(snapshot_keys(host, budget, heap, source, &[])).await?;
                let mut scope = KeyScope::new(keys, budget, heap)?;
                let (budget, heap) = scope.parts();
                pin!(stage_keys(host, budget, heap, rows, |budget, heap| keys
                    .next(host, budget, heap)))
                .await
            }
            Self::Captured(mut array) => {
                pin!(stage_keys(host, budget, heap, rows, |budget, heap| array
                    .next(host, budget, heap)))
                .await
            }
        }
    }
}

/// Collect arguments and follow guest continuations in the same future.
/// No host or guest state changes before the first poll.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> impl Future<Output = Result<WorkStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    Input::Begin(method).run(host, budget, heap, call.args, &mut [], Ok(Value::Undefined))
}

fn start(method: Method, args: &[Value]) -> Entry {
    let (shape, first) = match method {
        Method::Concat => (Shape::Concat, Action::Collect),
        Method::Zip | Method::ZipKeyed => {
            let source = args.first().copied().unwrap_or(Value::Undefined);
            let Value::Object(id) = source else {
                return Entry::Reject(Rejection::Object(source));
            };
            let shape = if matches!(method, Method::Zip) {
                Shape::Zip(id)
            } else {
                Shape::Keyed(id)
            };
            let action = match args.get(1) {
                Some(Value::Object(options)) => Action::Read(Field::Mode(*options)),
                None | Some(Value::Undefined) => Action::Collect,
                Some(_) => return Entry::Reject(Rejection::Options),
            };
            (shape, action)
        }
    };
    let build = Build {
        shape,
        mode: ZipMode::Shortest,
        padding: None,
        outer: None,
        count: 0,
        cursor: 0,
    };
    Entry::Build(build, first)
}

fn mode<H>(heap: &Heap<H>, value: Value) -> Result<Option<ZipMode>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::String(id) = value {
        let units = heap.string(id)?;
        if units == b"shortest".map(u16::from) {
            return Ok(Some(ZipMode::Shortest));
        }
        if units == b"longest".map(u16::from) {
            return Ok(Some(ZipMode::Longest));
        }
        if units == b"strict".map(u16::from) {
            return Ok(Some(ZipMode::Strict));
        }
    }
    Ok(matches!(value, Value::Undefined).then_some(ZipMode::Shortest))
}

const fn protected(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
    )
}

async fn stage_keys<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    rows: &mut Rows,
    mut next: impl FnMut(&mut Budget, &Heap<H>) -> Result<Option<PropertyKey>, Fault<H::Error>>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    for row in rows {
        budget.enter(host).await?;
        let key = next(budget, heap)?.ok_or(Fault::InvalidState)?;
        *row = [
            Value::Undefined,
            Value::Undefined,
            key.value(),
            Value::Undefined,
        ];
    }
    if next(budget, heap)?.is_some() {
        return Err(Fault::InvalidState);
    }
    Ok(())
}

fn read_key<E>(rows: &Rows, index: u32) -> Result<PropertyKey, Fault<E>> {
    let [_, _, name, _] = rows.get(size(index)?).ok_or(Fault::InvalidState)?;
    PropertyKey::from_value(*name).ok_or(Fault::InvalidState)
}

fn captured<E>(rows: &Rows, index: u32) -> Result<JointItem, Fault<E>> {
    let [source, method, name, padding] = *rows.get(size(index)?).ok_or(Fault::InvalidState)?;
    Ok(JointItem {
        object: object(source)?,
        method: if matches!(method, Value::Undefined) {
            None
        } else {
            Some(object(method)?)
        },
        key: if matches!(name, Value::Undefined) {
            None
        } else {
            Some(read_key(rows, index)?)
        },
        padding,
        done: false,
    })
}

fn closing<E>(
    rows: &Rows,
    outer: Option<ObjectId>,
    mut index: u32,
) -> Result<Option<ObjectId>, Fault<E>> {
    if outer.is_some() {
        let Some(i) = index.checked_sub(1) else {
            return Ok(outer);
        };
        index = i;
    }
    let [source, _, _, _] = rows.get(size(index)?).ok_or(Fault::InvalidState)?;
    Ok(Some(object(*source)?))
}

const fn object<E>(value: Value) -> Result<ObjectId, Fault<E>> {
    if let Value::Object(id) = value {
        Ok(id)
    } else {
        Err(Fault::InvalidState)
    }
}

fn size<E>(value: u32) -> Result<usize, Fault<E>> {
    usize::try_from(value).map_err(|_| Fault::Overflow)
}

const fn complete(step: BuiltinStep) -> WorkStep<Pending> {
    WorkStep::Run(CallStep::Complete(step))
}
