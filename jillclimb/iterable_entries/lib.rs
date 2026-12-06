//! Shared iterator consumers for collection construction, `AddEntriesFromIterable`
//! and `GroupBy`. On each item, the caller applies its operation and then
//! advances or closes the cursor. Guest callbacks never use native recursion.
#![no_std]
#![forbid(unsafe_code)]

use access::Get;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use iterator_record::{Progress as Iteration, Record};
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Values,
    Entries,
    GroupBy(Group),
}

impl Mode {
    /// Validate the arguments before even looking up @@iterator.
    pub fn group_by<H>(
        heap: &Heap<H>,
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
        Ok(Some(Self::GroupBy(Group {
            callback,
            index: Length::new(0).ok_or(Fault::InvalidState)?,
        })))
    }

    pub async fn open<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        pending(Record::open(host, budget, heap, items).await?, |r| {
            Stage::Open(self, r)
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Group {
    callback: ObjectId,
    index: Length,
}

#[derive(Clone, Copy, Debug)]
pub struct Cursor {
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
        if let Mode::GroupBy(group) = self.mode
            && group.index == Length::MAX
        {
            return self.close(host, budget, heap, TYPE_ERROR);
        }
        pending(self.record.step(host, budget, heap)?, |r| {
            Stage::Next(self, r)
        })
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
        pending(
            self.record.close(host, budget, heap, completion)?,
            Stage::Close,
        )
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
                match access::named(host, budget, heap, entry, &[u16::from(b'0')])? {
                    Get::Getter(callee) => Ok(getter(callee, entry, Stage::Key(self, entry))),
                    Get::Value(key) => self.value(host, budget, heap, entry, key),
                }
            }
        }
    }

    fn value<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        entry: ObjectId,
        key: Value,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match access::named(host, budget, heap, entry, &[u16::from(b'1')])? {
            Get::Getter(callee) => Ok(getter(callee, entry, Stage::Pair(self, key))),
            Get::Value(value) => Ok(Progress::Item(self, Entry::Pair(key, value))),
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
        match self.0 {
            Stage::Open(mode, r) => {
                let progress = r.resume(host, budget, heap, result)?;
                if let Iteration::Opened(record) = progress {
                    Cursor { mode, record }
                        .advance(host, budget, heap)
                        .map(Progress::Step)
                } else {
                    pending(progress, |r| Stage::Open(mode, r)).map(Progress::Step)
                }
            }
            Stage::Next(cursor, r) => match r.resume(host, budget, heap, result)? {
                Iteration::Value(item) => cursor.consume(host, budget, heap, item),
                Iteration::Done => Ok(Progress::Done),
                Iteration::Opened(_) => Err(Fault::InvalidState),
                Iteration::Step(step) => Ok(Progress::Step(
                    step.map_resume(|r| Self(Stage::Next(cursor, r))),
                )),
            },
            Stage::Close(r) => {
                pending(r.resume(host, budget, heap, result)?, Stage::Close).map(Progress::Step)
            }
            Stage::Key(cursor, entry) => match result {
                Ok(key) => cursor.value(host, budget, heap, entry, key),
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
    Open(Mode, iterator_record::Resume),
    Next(Cursor, iterator_record::Resume),
    Key(Cursor, ObjectId),
    Pair(Cursor, Value),
    Close(iterator_record::Resume),
}

const fn getter(callee: ObjectId, receiver: ObjectId, stage: Stage) -> Progress {
    Progress::Step(CallStep::Call {
        callee,
        receiver: Value::Object(receiver),
        args: Arguments::None,
        resume: Resume(stage),
    })
}

fn pending<E>(
    progress: Iteration,
    stage: impl FnOnce(iterator_record::Resume) -> Stage,
) -> Result<CallStep<Resume>, Fault<E>> {
    let Iteration::Step(step) = progress else {
        return Err(Fault::InvalidState);
    };
    Ok(step.map_resume(|r| Resume(stage(r))))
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
    heap.reserve(host, budget, 2, 10).await?;
    let mut batch = heap.batch();
    let name = PropertyKey::String(batch.intern_index(host, budget, length)?);
    if !batch.commit_define(host, budget, target, name, Descriptor::data(item).into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
