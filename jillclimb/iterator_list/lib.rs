//! ECMA-262 `IteratorToList` using a metered native frame's registers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use heap::{Heap, HeapHost};
use intrinsic::Intrinsic;
use iterator_record::{Progress as Item, Record};
use policy::{Budget, Fault, Resource};
use value::Value;

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    /// The entire register window is the resulting list.
    Done,
    Step(WorkStep<Resume>),
}

/// Between guest calls, the only retained values are the iterator record,
/// a pending protocol operation and the register count.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    count: usize,
    stage: Stage,
}

impl Resume {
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
        match self.resume(host, budget, heap, registers, result)? {
            Progress::Step(step) => Ok(step),
            Progress::Done => {
                let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
                let array = pin!(array_species::array_from_values(
                    host, budget, heap, registers, prototype
                ))
                .await?;
                Ok(WorkStep::Run(CallStep::Complete(array)))
            }
        }
    }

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
        budget.charge(host, Resource::Fuel, 1)?;
        if self.count != registers.len() {
            return Err(Fault::Capacity);
        }
        match self.stage {
            Stage::Read(record, next) => {
                let item = next.resume(host, budget, heap, result)?;
                advance(host, budget, heap, self.count, record, item)
            }
            Stage::Append(record, value) => {
                if !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                let item = record.step(host, budget, heap)?;
                let next = advance(host, budget, heap, self.count, Some(record), item)?;
                budget.check(host)?;
                *registers.last_mut().ok_or(Fault::Capacity)? = value;
                Ok(next)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Read(Option<Record>, iterator_record::Resume),
    Append(Record, Value),
}

/// `Iterator.prototype.toArray` acquires the receiver's next method directly.
pub fn to_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (Value::Object(object), None) = (call.receiver, call.new_target) else {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    };
    let first = Record::direct(host, budget, heap, object)?;
    // Acquiring the record must request a next or a getter call before
    // any result can indicate exhaustion.
    let Progress::Step(step) = begin(host, budget, heap, first)? else {
        return Err(Fault::InvalidState);
    };
    Ok(step)
}

/// Begin with a fresh frame and the result of acquiring the iterator.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    first: Item,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    advance(host, budget, heap, 0, None, first)
}

fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    count: usize,
    mut record: Option<Record>,
    mut item: Item,
) -> Result<Progress, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        match item {
            Item::Opened(iterator) => {
                if record.is_some() {
                    return Err(Fault::InvalidState);
                }
                item = iterator.step(host, budget, heap)?;
                record = Some(iterator);
            }
            Item::Value(value) => {
                heap.check_value(value)?;
                let iterator = record.ok_or(Fault::InvalidState)?;
                let slots = count.checked_add(1).ok_or(Fault::Overflow)?;
                let resume = Resume {
                    count: slots,
                    stage: Stage::Append(iterator, value),
                };
                return Ok(Progress::Step(WorkStep::Prepare { slots, resume }));
            }
            Item::Done => {
                if record.is_none() {
                    return Err(Fault::InvalidState);
                }
                return Ok(Progress::Done);
            }
            // IteratorStepValue propagates its own failures directly.
            Item::Step(step) => {
                let step = step.map_resume(|next| Resume {
                    count,
                    stage: Stage::Read(record, next),
                });
                return Ok(Progress::Step(WorkStep::Run(step)));
            }
        }
    }
}
