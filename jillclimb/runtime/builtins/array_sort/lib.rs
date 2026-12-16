//! Array sort and `toSorted`. Source reads, comparisons and ordered writes
//! are separate phases. Work values live in the invoking native frame.
#![no_std]

use core::pin::pin;

use jillclimb_array_read::Mode;
use jillclimb_array_write::Action;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::ArrayMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Input, jillclimb_array_length::Resume),
    Prepared(Sort),
    Reading(Read, jillclimb_array_read::Resume),
    Compare(
        Sort,
        jillclimb_stable_sort::Resume,
        jillclimb_array_compare::Resume,
    ),
    Writing(Write, jillclimb_array_write::Resume),
}

impl Phase {
    const fn length(self) -> usize {
        match self {
            Self::Length(..) => 0,
            Self::Prepared(sort) | Self::Compare(sort, ..) => sort.length,
            Self::Reading(read, _) => read.sort.length,
            Self::Writing(write, _) => write.length,
        }
    }

    fn check<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        slots: usize,
        value: Value,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let size = jillclimb_stable_sort::slots(self.length()).ok_or(Fault::Overflow)?;
        if slots != size {
            return Err(Fault::Capacity);
        }
        heap.check_value(value)
    }
}

#[derive(Clone, Copy, Debug)]
struct Input {
    object: ObjectId,
    comparator: Option<ObjectId>,
    copy: bool,
}

impl Input {
    fn length<E>(self, step: jillclimb_array_length::Step) -> Result<Step, Fault<E>> {
        let length = match step {
            jillclimb_array_length::Step::Length(length) => length.get(),
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(Step::Run(
                    step.map_resume(|next| Resume(Phase::Length(self, next))),
                ));
            }
        };
        // ArrayCreate's length check is observable before any index reads.
        if self.copy && u32::try_from(length).is_err() {
            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Error(
                ErrorKind::Range,
            ))));
        }
        let slots = jillclimb_stable_sort::slots(length).ok_or(Fault::Overflow)?;
        let sort = Sort {
            input: self,
            length,
        };
        Ok(Step::Prepare {
            slots,
            resume: Resume(Phase::Prepared(sort)),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Sort {
    input: Input,
    length: usize,
}

impl Sort {
    async fn compared<H>(
        self,
        host: &H,
        budget: &mut Budget,
        registers: &mut [Value],
        merge: jillclimb_stable_sort::Resume,
        step: jillclimb_array_compare::Step,
    ) -> Result<Work, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match step {
            jillclimb_array_compare::Step::Compared(order) => {
                let order = if self.input.comparator.is_some() {
                    order.reverse()
                } else {
                    order
                };
                Work::Merge(self, merge.accept(host, budget, registers, order).await?)
            }
            jillclimb_array_compare::Step::Invoke(step) => {
                Work::Yield(step.map_resume(|next| Resume(Phase::Compare(self, merge, next))))
            }
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Read {
    sort: Sort,
    next: usize,
    count: usize,
}

impl Read {
    /// Retain the original index until both the presence test and any
    /// ensuing read finish. Either operation can invoke guest code.
    fn received<E>(
        mut self,
        registers: &mut [Value],
        step: jillclimb_array_read::Step,
    ) -> Result<Work, Fault<E>> {
        match step {
            jillclimb_array_read::Step::Invoke(step) => {
                return Ok(Work::Yield(
                    step.map_resume(|next| Resume(Phase::Reading(self, next))),
                ));
            }
            jillclimb_array_read::Step::Value(value) => {
                *registers.get_mut(self.count).ok_or(Fault::Capacity)? = value;
                self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
            }
            jillclimb_array_read::Step::Absent => {}
        }
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Work::Read(self))
    }
}

#[derive(Clone, Copy, Debug)]
struct Write {
    object: ObjectId,
    length: usize,
    first: usize,
    count: usize,
    next: usize,
}

impl Write {
    /// Step past this index before a setter or deletion trap can suspend.
    fn advance<E>(&mut self, registers: &[Value]) -> Result<Action, Fault<E>> {
        let index = self.next;
        self.next = index.checked_add(1).ok_or(Fault::Overflow)?;
        if index >= self.count {
            return Ok(Action::Delete);
        }
        let slot = self.first.checked_add(index).ok_or(Fault::Overflow)?;
        Ok(Action::Set(*registers.get(slot).ok_or(Fault::Capacity)?))
    }
}

enum Work {
    Read(Read),
    Merge(Sort, jillclimb_stable_sort::Step),
    Write(Write),
    Yield(CallStep<Resume>),
}

impl Work {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        registers: &mut [Value],
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            self = match self {
                Self::Yield(step) => return Ok(step),
                Self::Read(read) => {
                    if read.next == read.sort.length {
                        let step =
                            jillclimb_stable_sort::start(host, budget, registers, read.count)
                                .await?;
                        Self::Merge(read.sort, step)
                    } else {
                        let mode = if read.sort.input.copy {
                            Mode::Dense
                        } else {
                            Mode::Sparse
                        };
                        let step = pin!(jillclimb_array_read::begin(
                            host,
                            budget,
                            heap,
                            read.sort.input.object,
                            read.next,
                            mode
                        ))
                        .await?;
                        read.received(registers, step)?
                    }
                }
                Self::Merge(
                    sort,
                    jillclimb_stable_sort::Step::Compare {
                        left,
                        right,
                        resume,
                    },
                ) => {
                    // Ask whether the incoming value precedes the earlier
                    // one. Ties still take the earlier run. Default string
                    // conversions keep their left-to-right effect order.
                    let (first, second) = if sort.input.comparator.is_some() {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    let step = pin!(jillclimb_array_compare::begin(
                        host,
                        budget,
                        heap,
                        integers,
                        sort.input.comparator,
                        first,
                        second
                    ))
                    .await?;
                    sort.compared(host, budget, registers, resume, step).await?
                }
                Self::Merge(sort, jillclimb_stable_sort::Step::Done { first, count }) => {
                    if sort.input.copy {
                        let object =
                            pin!(copied(host, budget, heap, registers, first, count)).await?;
                        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                            object,
                        ))));
                    }
                    Self::Write(Write {
                        object: sort.input.object,
                        length: sort.length,
                        first,
                        count,
                        next: 0,
                    })
                }
                Self::Write(mut write) => {
                    let index = write.next;
                    if index == write.length {
                        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                            write.object,
                        ))));
                    }
                    let action = write.advance(registers)?;
                    let step = pin!(jillclimb_array_write::begin(
                        host,
                        budget,
                        heap,
                        write.object,
                        index,
                        action
                    ))
                    .await?;
                    if let Some(step) = step {
                        return Ok(step.map_resume(|next| Resume(Phase::Writing(write, next))));
                    }
                    Self::Write(write)
                }
            }
        }
    }
}

/// The intrinsic result of `toSorted` is unobservable until returned.
/// Materialize it in one batch so a failed comparison or write cannot
/// leave an unpublished guest array or any of its properties behind.
async fn copied<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &[Value],
    first: usize,
    count: usize,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let end = first.checked_add(count).ok_or(Fault::Overflow)?;
    let items = registers.get(first..end).ok_or(Fault::Capacity)?;
    let (slots, units) = jillclimb_array_like::list_capacity(items.len()).ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let result = jillclimb_array_like::array_from_list(host, budget, &mut batch, items)?;
    budget.check(host)?;
    batch.commit();
    Ok(result)
}

pub const fn handles(method: ArrayMethod) -> bool {
    matches!(method, ArrayMethod::Sort | ArrayMethod::ToSorted)
}

/// The comparator is validated before the receiver or its length is read.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if !handles(method) {
        return Err(Fault::Unsupported);
    }
    if call.new_target.is_some() {
        return Ok(Step::Run(TYPE_ERROR));
    }
    let value = call.arg(0);
    let comparator = if matches!(value, Value::Undefined) {
        None
    } else if let Value::Object(callee) = value
        && heap.kind(callee)?.is_callable()
    {
        Some(callee)
    } else {
        return Ok(Step::Run(TYPE_ERROR));
    };
    let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(Step::Run(TYPE_ERROR));
    };
    let input = Input {
        object,
        comparator,
        copy: method == ArrayMethod::ToSorted,
    };
    let step = pin!(jillclimb_array_length::begin(host, budget, heap, object)).await?;
    input.length(step)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (Ok(value) | Err(value)) = result;
    resume.0.check(host, budget, heap, registers.len(), value)?;
    if result.is_err() {
        return Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(value))));
    }
    let work = match resume.0 {
        Phase::Length(input, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return input.length(step);
        }
        Phase::Prepared(sort) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            Ok(Work::Read(Read {
                sort,
                next: 0,
                count: 0,
            }))
        }
        Phase::Reading(read, next) => {
            let step =
                pin!(next.resume(host, budget, heap, read.sort.input.object, read.next, value))
                    .await?;
            read.received(registers, step)
        }
        Phase::Compare(sort, merge, next) => {
            let step = pin!(jillclimb_array_compare::resume(
                host,
                budget,
                heap,
                integers,
                next,
                Ok(value)
            ))
            .await?;
            sort.compared(host, budget, registers, merge, step).await
        }
        Phase::Writing(write, next) => {
            if !next.accepted(value)? {
                return Ok(Step::Run(TYPE_ERROR));
            }
            Ok(Work::Write(write))
        }
    }?;
    pin!(work.run(host, budget, heap, integers, registers))
        .await
        .map(Step::Run)
}
