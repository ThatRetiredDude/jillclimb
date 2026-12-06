//! ECMA-262 §27.1.3.2. Capture inputs for Iterator.concat, Iterator.zip
//! and Iterator.zipKeyed before atomically publishing the helper.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::{Get, get, named};
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use heap::{Heap, HeapHost, JointItem, JointKind, ZipMode, snapshot_keys};
use intrinsic::{IteratorMethod, WellKnownSymbol};
use iterator_record::{Progress, Record, Strings};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const NORMAL: BuiltinStep = BuiltinStep::Return(Value::Undefined);
const WIDTH: usize = 4;

// One native frame row holds a source, method, key and padding value.
type Rows = [[Value; WIDTH]];

#[derive(Clone, Copy, Debug)]
pub struct Resume(Pending);

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let (rows, rest) = registers.as_chunks_mut::<WIDTH>();
        if !rest.is_empty() {
            return Err(Fault::InvalidState);
        }
        let (build, action) = match self.0 {
            Pending::Prepared(build, expected, resume) => {
                if rows.len() != expected || !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                let action = match resume {
                    Prepared::Concat => Action::Input,
                    Prepared::Keys => Action::Keys,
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
            Pending::Iterator(build, phase, pending) => {
                let progress = pending.resume(host, budget, heap, result)?;
                (build, Action::Progress(phase, progress))
            }
            Pending::Close(outer, next) => {
                let step = next.resume(host, budget, heap, result, |i| closing(rows, outer, i))?;
                return Ok(WorkStep::Run(
                    step.map_resume(|r| Self(Pending::Close(outer, r))),
                ));
            }
        };
        pin!(build.run(host, budget, heap, call, rows, action)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Prepared(Build, usize, Prepared),
    Getter(Build, Field),
    Iterator(Build, Phase, iterator_record::Resume),
    Close(Option<ObjectId>, iterator_close::Resume),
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
            Shape::Zip => JointKind::Zip(self.mode),
            Shape::Keyed => JointKind::Keyed(self.mode),
        }
    }

    fn prepare<E>(self, n: usize, resume: Prepared) -> Result<WorkStep<Resume>, Fault<E>> {
        let slots = n.checked_mul(WIDTH).ok_or(Fault::Overflow)?;
        Ok(WorkStep::Prepare {
            slots,
            resume: Resume(Pending::Prepared(self, n, resume)),
        })
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        rows: &mut Rows,
        mut action: Action,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            action = match action {
                Action::Collect => match self.shape {
                    Shape::Concat => {
                        if !call.args.is_empty() {
                            return self.prepare(call.args.len(), Prepared::Concat);
                        }
                        Action::Finish
                    }
                    Shape::Zip => Action::Open(Phase::Outer, call.arg(0)),
                    Shape::Keyed => {
                        let n = heap.own_key_count(host, budget, object(call.arg(0))?)?;
                        if n != 0 {
                            return self.prepare(n, Prepared::Keys);
                        }
                        Action::Finish
                    }
                },
                Action::Keys => {
                    pin!(save_keys(host, budget, heap, object(call.arg(0))?, rows)).await?;
                    Action::Input
                }
                Action::Input => self.input(host, budget, heap, call, rows)?,
                Action::Read(field, receiver, Get::Getter(callee)) => {
                    return Ok(WorkStep::Run(CallStep::Call {
                        callee,
                        receiver: Value::Object(receiver),
                        args: Arguments::None,
                        resume: Resume(Pending::Getter(self, field)),
                    }));
                }
                Action::Read(field, _, Get::Value(value)) | Action::Value(field, value) => {
                    self.value(host, budget, heap, rows, field, value)?
                }
                Action::Open(phase, source) => {
                    let progress = pin!(phase.open(host, budget, heap, source)).await?;
                    Action::Progress(phase, progress)
                }
                Action::Progress(phase, Progress::Step(CallStep::Complete(outcome))) => {
                    if phase == Phase::ClosePadding && matches!(outcome, BuiltinStep::Return(_)) {
                        Action::Finish
                    } else {
                        // An abrupt inner acquisition also closes the still-open
                        // outer iterator, after closing the acquired inputs.
                        let outer = if phase == Phase::Inner {
                            self.outer.map(Record::iterator)
                        } else {
                            None
                        };
                        Action::Fail(outcome, outer)
                    }
                }
                Action::Progress(phase, Progress::Step(step)) => {
                    let step = step.map_resume(|r| Resume(Pending::Iterator(self, phase, r)));
                    return Ok(WorkStep::Run(step));
                }
                Action::Progress(Phase::Inner, Progress::Opened(record)) => {
                    if self.shape == Shape::Zip {
                        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                        return self.prepare(size(count)?, Prepared::Append(record));
                    }
                    Action::Append(record)
                }
                Action::Progress(phase, progress) => self.iterated(rows, phase, progress)?,
                Action::Append(record) => {
                    self.append(rows, record.iterator(), record.next_method())?;
                    Action::Input
                }
                Action::Padding => {
                    self.cursor = 0;
                    if let Some(padding) = self.padding {
                        if self.shape == Shape::Keyed {
                            Action::Pad
                        } else {
                            Action::Open(Phase::Padding, Value::Object(padding))
                        }
                    } else {
                        Action::Finish
                    }
                }
                Action::Pad => self.pad(host, budget, heap, rows)?,
                Action::Finish => {
                    let slots = size(self.count)?.checked_add(1).ok_or(Fault::Overflow)?;
                    pin!(heap.reserve(host, budget, slots, 0)).await?;
                    let id =
                        heap.create_joint_iterator(host, budget, self.kind(), self.count, |i| {
                            captured(rows, i)
                        })?;
                    return Ok(complete(BuiltinStep::Return(Value::Object(id))));
                }
                Action::Fail(error, outer) => {
                    return self.fail(host, budget, heap, rows, error, outer);
                }
            };
        }
    }

    fn fail<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        rows: &Rows,
        error: BuiltinStep,
        outer: Option<ObjectId>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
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
        let step = iterator_close::begin(host, budget, heap, count, error, |i| {
            closing(rows, outer, i)
        })?;
        Ok(WorkStep::Run(
            step.map_resume(|r| Resume(Pending::Close(outer, r))),
        ))
    }

    fn input<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        call: Call<'_>,
        rows: &Rows,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.shape {
            Shape::Concat => {
                let Some(&value) = call.args.get(size(self.count)?) else {
                    return Ok(Action::Finish);
                };
                let Value::Object(source) = value else {
                    return Ok(Action::Fail(TYPE_ERROR, None));
                };
                let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator)?);
                let method = get(host, budget, heap, source, key)?;
                Ok(Action::Read(Field::Method(source), source, method))
            }
            Shape::Zip => {
                let record = self.outer.ok_or(Fault::InvalidState)?;
                Ok(Action::Progress(
                    Phase::InputStep,
                    record.step(host, budget, heap)?,
                ))
            }
            Shape::Keyed => {
                if size(self.cursor)? == rows.len() {
                    return Ok(Action::Padding);
                }
                let key = read_key(rows, self.cursor)?;
                let source = object(call.arg(0))?;
                // Earlier getters may delete keys or alter enumerability.
                if heap
                    .own(host, budget, source, key)?
                    .is_none_or(|d| !d.enumerable)
                {
                    self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
                    return Ok(Action::Input);
                }
                Ok(Action::Read(
                    Field::Input,
                    source,
                    get(host, budget, heap, source, key)?,
                ))
            }
        }
    }

    fn value<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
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
                    return Ok(Action::Fail(TYPE_ERROR, None));
                };
                self.mode = mode;
                if mode == ZipMode::Longest {
                    let padding = named(host, budget, heap, options, &b"padding".map(u16::from))?;
                    return Ok(Action::Read(Field::Padding, options, padding));
                }
                Ok(Action::Collect)
            }
            Field::Padding => {
                if let Value::Object(id) = value {
                    self.padding = Some(id);
                } else if !matches!(value, Value::Undefined) {
                    return Ok(Action::Fail(TYPE_ERROR, None));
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
                Ok(Action::Fail(TYPE_ERROR, None))
            }
            Field::Input => {
                if matches!(value, Value::Undefined) {
                    self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
                    Ok(Action::Input)
                } else {
                    Ok(Action::Open(Phase::Inner, value))
                }
            }
            Field::PadItem => self.pad_item(rows, value),
        }
    }

    fn iterated<E>(
        &mut self,
        rows: &mut Rows,
        phase: Phase,
        progress: Progress,
    ) -> Result<Action, Fault<E>> {
        match (phase, progress) {
            (Phase::Outer, Progress::Opened(record)) => {
                self.outer = Some(record);
                Ok(Action::Input)
            }
            (Phase::InputStep, Progress::Done) => {
                self.outer = None;
                Ok(Action::Padding)
            }
            (Phase::InputStep, Progress::Value(source)) => Ok(Action::Open(Phase::Inner, source)),
            (Phase::Padding, Progress::Opened(record)) => {
                self.outer = Some(record);
                Ok(Action::Pad)
            }
            (Phase::PadStep, Progress::Done) => Ok(Action::Finish),
            (Phase::PadStep, Progress::Value(value)) => self.pad_item(rows, value),
            _ => Err(Fault::InvalidState),
        }
    }

    fn append<E>(
        &mut self,
        rows: &mut Rows,
        source: ObjectId,
        method: Option<ObjectId>,
    ) -> Result<(), Fault<E>> {
        let mut key = Value::Undefined;
        if self.shape == Shape::Keyed {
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
                return Ok(Action::Progress(
                    Phase::ClosePadding,
                    record.close(host, budget, heap, NORMAL)?,
                ));
            }
            return Ok(Action::Progress(
                Phase::PadStep,
                record.step(host, budget, heap)?,
            ));
        }
        if self.cursor == self.count {
            return Ok(Action::Finish);
        }
        let source = self.padding.ok_or(Fault::InvalidState)?;
        let key = read_key(rows, self.cursor)?;
        Ok(Action::Read(
            Field::PadItem,
            source,
            get(host, budget, heap, source, key)?,
        ))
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
    Zip,
    Keyed,
}

#[derive(Clone, Copy, Debug)]
enum Prepared {
    Concat,
    Keys,
    Append(Record),
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Mode(ObjectId),
    Padding,
    Method(ObjectId),
    Input,
    PadItem,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Outer,
    InputStep,
    Inner,
    Padding,
    PadStep,
    ClosePadding,
}

impl Phase {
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
        if self == Self::Inner {
            pin!(Record::flattenable(
                host,
                budget,
                heap,
                source,
                Strings::Reject
            ))
            .await
        } else {
            pin!(Record::open(host, budget, heap, source)).await
        }
    }
}

enum Action {
    Collect,
    Keys,
    Input,
    Read(Field, ObjectId, Get),
    Value(Field, Value),
    Open(Phase, Value),
    Progress(Phase, Progress),
    Append(Record),
    Padding,
    Pad,
    Finish,
    Fail(BuiltinStep, Option<ObjectId>),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let shape = if method == IteratorMethod::Concat {
        Shape::Concat
    } else if method == IteratorMethod::Zip {
        Shape::Zip
    } else if method == IteratorMethod::ZipKeyed {
        Shape::Keyed
    } else {
        return Err(Fault::InvalidState);
    };
    let build = Build {
        shape,
        mode: ZipMode::Shortest,
        padding: None,
        outer: None,
        count: 0,
        cursor: 0,
    };
    let mut first = Action::Collect;
    if shape != Shape::Concat {
        if !matches!(call.arg(0), Value::Object(_)) {
            return Ok(complete(TYPE_ERROR));
        }
        if let Value::Object(id) = call.arg(1) {
            first = Action::Read(
                Field::Mode(id),
                id,
                named(host, budget, heap, id, &b"mode".map(u16::from))?,
            );
        } else if !matches!(call.arg(1), Value::Undefined) {
            return Ok(complete(TYPE_ERROR));
        }
    }
    pin!(build.run(host, budget, heap, call, &mut [], first)).await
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

/// Release the temporary key list before invoking any guest code. The
/// frame retains all keys, including initially non-enumerable ones.
async fn save_keys<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: ObjectId,
    rows: &mut Rows,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let mut keys = pin!(snapshot_keys(host, budget, heap, source, &[])).await?;
    let saved = (|| {
        for row in rows {
            let key = keys.next(host, budget, heap)?.ok_or(Fault::InvalidState)?;
            let name = match key {
                PropertyKey::String(s) => Value::String(s),
                PropertyKey::Symbol(s) => Value::Symbol(s),
            };
            *row = [Value::Undefined, Value::Undefined, name, Value::Undefined];
        }
        if keys.next(host, budget, heap)?.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    })();
    keys.release(budget, heap)?;
    saved
}

fn read_key<E>(rows: &Rows, index: u32) -> Result<PropertyKey, Fault<E>> {
    let [_, _, name, _] = rows.get(size(index)?).ok_or(Fault::InvalidState)?;
    if let Value::String(s) = name {
        return Ok(PropertyKey::String(*s));
    }
    if let Value::Symbol(s) = name {
        return Ok(PropertyKey::Symbol(*s));
    }
    Err(Fault::InvalidState)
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

const fn complete(step: BuiltinStep) -> WorkStep<Resume> {
    WorkStep::Run(CallStep::Complete(step))
}
