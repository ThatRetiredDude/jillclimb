//! ECMA-262 `IteratorToList` and ECMA-402 `StringListFromIterable` using
//! a metered native frame's registers.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterator_record::{Acquisition, Progress as Item, Record};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    /// The entire register window is the resulting list.
    Done,
    Step(WorkStep<Resume>),
}

/// A standalone toArray call owns its final array allocation. A list
/// collected for another builtin must return its registers to that builtin.
#[derive(Clone, Copy, Debug)]
pub struct ToArray(Resume);

impl ToArray {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.0.stage, Stage::Close(next) if next.preserves_throw())
    }

    /// Finish an `Iterator.prototype.toArray` call in the current realm.
    pub async fn resume_array<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0.resume(host, budget, heap, registers, result)? {
            Progress::Step(step) => Ok(step.map_resume(Self)),
            Progress::Done => {
                let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
                let array = pin!(jillclimb_array_species::array_from_values(
                    host, budget, heap, registers, prototype
                ))
                .await?;
                Ok(WorkStep::Run(CallStep::Complete(array)))
            }
        }
    }
}

/// Retain the collection policy across guest calls and frame growth.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    elements: PendingGetter<Elements>,
    count: usize,
    stage: Stage,
}

impl Resume {
    /// Resume after a guest call or after the VM grows the register window.
    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.elements.enter(heap)?;
        heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if self.count != registers.len() {
            return Err(Fault::Capacity);
        }
        match self.stage {
            Stage::Close(next) => {
                let step = next.resume(host, budget, heap, result)?;
                budget.charge(host, Resource::Fuel, 1)?;
                Ok(closing(self.elements, self.count, step))
            }
            Stage::Open(next) => {
                let first = next.resume(host, budget, heap, result)?;
                acquire(host, budget, heap, self.elements, first).map(Progress::Step)
            }
            Stage::Read(record, next) => {
                let item = next.resume(host, budget, heap, result)?;
                advance(host, budget, heap, self.elements, self.count, record, item)
            }
            Stage::Append(record, value) => {
                if !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                let item = record.step(host, budget, heap)?;
                let next = advance(
                    host,
                    budget,
                    heap,
                    self.elements,
                    self.count,
                    record,
                    Item::Step(item),
                )?;
                budget.check(host)?;
                *registers.last_mut().ok_or(Fault::Capacity)? = value;
                Ok(next)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Elements {
    All,
    Strings,
}

/// Keep acquisition and the first call under the same heap borrow.
/// The heap is released across guest calls and register window growth.
impl Elements {
    pub fn direct<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let owner = heap.suspend_getter(self)?;
        let first = Record::direct(host, budget, heap, object)?;
        acquire(host, budget, heap, owner, first)
    }

    pub async fn open<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let owner = heap.suspend_getter(self)?;
        let first = pin!(Record::open(host, budget, heap, value)).await?;
        acquire(host, budget, heap, owner, first)
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Close(jillclimb_iterator_record::Closing),
    Open(jillclimb_iterator_record::Opening),
    Read(Record, jillclimb_iterator_record::Resume),
    Append(Record, Value),
}

/// `Iterator.prototype.toArray` acquires the receiver's next method directly.
pub fn to_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<ToArray>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (Value::Object(object), None) = (call.receiver, call.new_target) else {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    Elements::All
        .direct(host, budget, heap, object)
        .map(|step| step.map_resume(ToArray))
}

pub fn from_method<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    method: Value,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let owner = heap.suspend_getter(Elements::All)?;
    let first = Record::from_method(host, budget, heap, value, method)?;
    acquire(host, budget, heap, owner, Acquisition::Step(first))
}

fn acquire<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    elements: PendingGetter<Elements>,
    first: Acquisition,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let step = match first {
        Acquisition::Step(step) => step.map_resume(|r| Resume {
            elements,
            count: 0,
            stage: Stage::Open(r),
        }),
        Acquisition::Opened(record) => {
            let step = record.step(host, budget, heap)?;
            budget.charge(host, Resource::Fuel, 1)?;
            step.map_resume(|r| Resume {
                elements,
                count: 0,
                stage: Stage::Read(record, r),
            })
        }
    };
    Ok(WorkStep::Run(step))
}

fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    elements: PendingGetter<Elements>,
    count: usize,
    record: Record,
    item: Item,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match item {
        Item::Value(value) => {
            heap.check_value(value)?;
            let iterator = record;
            if matches!(elements.enter(heap)?, Elements::Strings)
                && !matches!(value, Value::String(_))
            {
                let step =
                    iterator.close(host, budget, heap, BuiltinStep::Error(ErrorKind::Type))?;
                budget.charge(host, Resource::Fuel, 1)?;
                return Ok(closing(elements, count, step));
            }
            let slots = count.checked_add(1).ok_or(Fault::Overflow)?;
            let resume = Resume {
                elements,
                count: slots,
                stage: Stage::Append(iterator, value),
            };
            Ok(Progress::Step(WorkStep::Prepare { slots, resume }))
        }
        Item::Done => Ok(Progress::Done),
        // IteratorStepValue propagates its own failures directly.
        Item::Step(step) => {
            let step = step.map_resume(|next| Resume {
                elements,
                count,
                stage: Stage::Read(record, next),
            });
            Ok(Progress::Step(WorkStep::Run(step)))
        }
    }
}

fn closing(
    elements: PendingGetter<Elements>,
    count: usize,
    step: CallStep<jillclimb_iterator_record::Closing>,
) -> Progress {
    Progress::Step(WorkStep::Run(step.map_resume(|next| Resume {
        elements,
        count,
        stage: Stage::Close(next),
    })))
}
