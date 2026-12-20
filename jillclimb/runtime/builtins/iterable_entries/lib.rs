//! Shared iterator consumers for collection construction, `AddEntriesFromIterable`
//! and `GroupBy`. On each item, the caller applies its operation and then
//! advances or closes the cursor. Guest callbacks never use native recursion.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_iterator_record::{Acquisition, Progress as Iteration, Record};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Retain the iterable checked together with the callback while the
/// caller allocates its result target before invoking @@iterator.
pub struct Source {
    owner: PendingGetter<()>,
    mode: Mode,
    items: Value,
}

impl Source {
    pub fn values<H>(heap: &mut Heap<H>, items: Value) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Self::new(heap, items, Mode::Values)
    }

    pub fn entries<H>(heap: &mut Heap<H>, items: Value) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Self::new(heap, items, Mode::Entries)
    }

    fn new<H>(heap: &mut Heap<H>, items: Value, mode: Mode) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self {
            owner: heap.suspend_getter(())?,
            items,
            mode,
        })
    }

    /// Validate the arguments before even looking up @@iterator.
    pub fn group_by<H>(
        heap: &mut Heap<H>,
        items: Value,
        callback: Value,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(items, Value::Null | Value::Undefined) {
            return Ok(None);
        }
        let Value::Object(callback) = callback else {
            return Ok(None);
        };
        if !heap.kind(callback)?.is_callable() {
            return Ok(None);
        }
        let group = Group {
            callback,
            index: Length::new(0).ok_or(Fault::InvalidState)?,
        };
        Self::new(heap, items, Mode::GroupBy(group)).map(Some)
    }

    pub async fn open<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        heap.check_payer(budget)?;
        let first = pin!(Record::open(host, budget, heap, self.items)).await?;
        self.mode.acquire(host, budget, heap, self.owner, first)
    }
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Values,
    Entries,
    GroupBy(Group),
}

impl Mode {
    fn acquire<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        owner: PendingGetter<()>,
        first: Acquisition,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match first {
            Acquisition::Opened(record) => Cursor {
                mode: self,
                record,
                owner,
            }
            .advance(host, budget, heap),
            Acquisition::Step(step) => Ok(step.map_resume(|r| Resume(Stage::Open(owner, self, r)))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Group {
    callback: ObjectId,
    index: Length,
}

#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    owner: PendingGetter<()>,
    record: Record,
    mode: Mode,
}

impl Cursor {
    pub const fn grouping(self) -> bool {
        matches!(self.mode, Mode::GroupBy(_))
    }

    pub fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        heap.check_payer(budget)?;
        if let Mode::GroupBy(group) = self.mode
            && group.index == Length::MAX
        {
            return self.close(host, budget, heap, TYPE_ERROR);
        }
        Ok(self
            .record
            .step(host, budget, heap)?
            .map_resume(|r| Resume(Stage::Next(self, r))))
    }

    pub fn close<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        completion: BuiltinStep,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        heap.check_payer(budget)?;
        Ok(self
            .record
            .close(host, budget, heap, completion)?
            .map_resume(|r| Resume(Stage::Close(self.owner, r))))
    }

    fn consume<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        item: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.mode {
            Mode::Values => Ok(Progress::Item(self, Entry::One(item))),
            Mode::GroupBy(mut group) => {
                let index = Value::Number(group.index.number());
                group.index = group
                    .index
                    .get()
                    .checked_add(1)
                    .and_then(Length::new)
                    .ok_or(Fault::InvalidState)?;
                self.mode = Mode::GroupBy(group);
                Ok(Progress::Step(CallStep::Call {
                    callee: group.callback,
                    receiver: Value::Undefined,
                    args: Arguments::Two([item, index]),
                    resume: Resume(Stage::Pair(self, item)),
                }))
            }
            Mode::Entries => {
                let Value::Object(entry) = item else {
                    return self
                        .close(host, budget, heap, TYPE_ERROR)
                        .map(Progress::Step);
                };
                self.read_entry(host, budget, heap, entry, None)
            }
        }
    }

    /// Read "0" before "1". Either Get can suspend and change the
    /// remaining lookup, including through an exotic prototype.
    fn read_entry<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        entry: ObjectId,
        mut key: Option<Value>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let index = if key.is_some() { b'1' } else { b'0' };
            let name = PropertyKey::String(jillclimb_string_unit::id(u16::from(index)));
            let step = jillclimb_proxy_trap::read_key(
                host,
                budget,
                heap,
                entry,
                name,
                Value::Object(entry),
            )?;
            let CallStep::Complete(outcome) = step else {
                let stage = match key {
                    Some(key) => Stage::Pair(self, key),
                    None => Stage::Key(self, entry),
                };
                return Ok(Progress::Step(step.map_resume(|()| Resume(stage))));
            };
            let BuiltinStep::Return(value) = outcome else {
                return self.close(host, budget, heap, outcome).map(Progress::Step);
            };
            if let Some(key) = key {
                return Ok(Progress::Item(self, Entry::Pair(key, value)));
            }
            key = Some(value);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Entry {
    One(Value),
    Pair(Value, Value),
}

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    Item(Cursor, Entry),
    Done,
    Step(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Stage);

impl Resume {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.0, Stage::Close(_, next) if next.preserves_throw())
    }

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
        let owner = match self.0 {
            Stage::Open(owner, ..) | Stage::Close(owner, _) => owner,
            Stage::Next(cursor, _) | Stage::Key(cursor, _) | Stage::Pair(cursor, _) => cursor.owner,
        };
        owner.enter(heap)?;
        heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        match self.0 {
            Stage::Open(_, mode, r) => {
                let progress = r.resume(host, budget, heap, result)?;
                mode.acquire(host, budget, heap, owner, progress)
                    .map(Progress::Step)
            }
            Stage::Next(cursor, r) => match r.resume(host, budget, heap, result)? {
                Iteration::Value(item) => cursor.consume(host, budget, heap, item),
                Iteration::Done => Ok(Progress::Done),
                Iteration::Step(step) => Ok(Progress::Step(
                    step.map_resume(|r| Self(Stage::Next(cursor, r))),
                )),
            },
            Stage::Close(_, r) => Ok(Progress::Step(
                r.resume(host, budget, heap, result)?
                    .map_resume(|r| Self(Stage::Close(owner, r))),
            )),
            Stage::Key(cursor, entry) => match result {
                Ok(key) => cursor.read_entry(host, budget, heap, entry, Some(key)),
                Err(error) => cursor
                    .close(host, budget, heap, BuiltinStep::Throw(error))
                    .map(Progress::Step),
            },
            Stage::Pair(cursor, item) => {
                let other = match result {
                    Ok(other) => other,
                    Err(error) => {
                        return cursor
                            .close(host, budget, heap, BuiltinStep::Throw(error))
                            .map(Progress::Step);
                    }
                };
                let pair = if cursor.grouping() {
                    Entry::Pair(other, item)
                } else {
                    Entry::Pair(item, other)
                };
                Ok(Progress::Item(cursor, pair))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Open(PendingGetter<()>, Mode, jillclimb_iterator_record::Opening),
    Next(Cursor, jillclimb_iterator_record::Resume),
    Key(Cursor, ObjectId),
    Pair(Cursor, Value),
    Close(PendingGetter<()>, jillclimb_iterator_record::Closing),
}

/// Append to a hidden group array using an own data property. No inherited
/// setter runs. The staged index and length update commit together.
pub async fn append<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    group: Value,
    item: Value,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(target) = group else {
        return Err(Fault::InvalidState);
    };
    let ObjectKind::Array {
        length,
        writable: true,
    } = heap.kind(target)?
    else {
        return Err(Fault::InvalidState);
    };
    if length == u32::MAX {
        return Err(Fault::Overflow);
    }
    heap.check_value(item)?;
    pin!(heap.reserve(host, budget, 2, 10)).await?;
    let mut batch = heap.batch();
    let name = PropertyKey::String(batch.intern_index(host, budget, length)?);
    if !batch.commit_define(host, budget, target, name, Descriptor::data(item).into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
