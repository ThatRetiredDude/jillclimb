//! Array sort and `toSorted`. Source reads, comparisons and ordered writes
//! are separate phases. Work values live in the invoking native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use array_write::Set;
use bigint_store::{BigIntHost, BigInts};
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use heap::{Heap, HeapHost};
use intrinsic::ArrayMethod;
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Input, array_length::Resume),
    Prepared(Sort),
    Getter(Read),
    Compare(Sort, stable_sort::Resume, array_compare::Resume),
    Setter(Write),
}

impl Phase {
    const fn length(self) -> usize {
        match self {
            Self::Length(..) => 0,
            Self::Prepared(sort) | Self::Compare(sort, ..) => sort.length,
            Self::Getter(read) => read.sort.length,
            Self::Setter(write) => write.length,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Input {
    object: ObjectId,
    comparator: Option<ObjectId>,
    copy: bool,
}

impl Input {
    fn length<E>(self, step: array_length::Step) -> Result<Step, Fault<E>> {
        let length = match step {
            array_length::Step::Length(length) => length.get(),
            array_length::Step::Invoke(step) => {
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
        let slots = stable_sort::slots(length).ok_or(Fault::Overflow)?;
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
    fn compared<H>(
        self,
        host: &H,
        budget: &mut Budget,
        registers: &mut [Value],
        merge: stable_sort::Resume,
        step: array_compare::Step,
    ) -> Result<Work, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match step {
            array_compare::Step::Compared(order) => {
                Work::Merge(self, merge.accept(host, budget, registers, order)?)
            }
            array_compare::Step::Invoke(step) => {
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
    fn add<E>(&mut self, registers: &mut [Value], value: Value) -> Result<(), Fault<E>> {
        *registers.get_mut(self.count).ok_or(Fault::Capacity)? = value;
        self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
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

enum Work {
    Read(Read),
    Merge(Sort, stable_sort::Step),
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
            budget.charge(host, Resource::Fuel, 1)?;
            self = match self {
                Self::Yield(step) => return Ok(step),
                Self::Read(mut read) => {
                    if read.next == read.sort.length {
                        let step = stable_sort::start(host, budget, registers, read.count)?;
                        Self::Merge(read.sort, step)
                    } else {
                        let object = read.sort.input.object;
                        let got = pin!(array_like::element_get(
                            host, budget, heap, object, read.next
                        ))
                        .await?;
                        read.next = read.next.checked_add(1).ok_or(Fault::Overflow)?;
                        match got {
                            Some(Get::Getter(callee)) => {
                                return Ok(CallStep::Call {
                                    callee,
                                    receiver: Value::Object(object),
                                    args: Arguments::None,
                                    resume: Resume(Phase::Getter(read)),
                                });
                            }
                            Some(Get::Value(value)) => read.add(registers, value)?,
                            None if read.sort.input.copy => {
                                read.add(registers, Value::Undefined)?
                            }
                            None => {}
                        }
                        Self::Read(read)
                    }
                }
                Self::Merge(
                    sort,
                    stable_sort::Step::Compare {
                        left,
                        right,
                        resume,
                    },
                ) => {
                    let step = pin!(array_compare::begin(
                        host,
                        budget,
                        heap,
                        integers,
                        sort.input.comparator,
                        left,
                        right
                    ))
                    .await?;
                    sort.compared(host, budget, registers, resume, step)?
                }
                Self::Merge(sort, stable_sort::Step::Done { first, count }) => {
                    if sort.input.copy {
                        let end = first.checked_add(count).ok_or(Fault::Overflow)?;
                        let values = registers.get(first..end).ok_or(Fault::Capacity)?;
                        let object = pin!(copied(host, budget, heap, values)).await?;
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
                    write.next = index.checked_add(1).ok_or(Fault::Overflow)?;
                    if index < write.count {
                        let slot = write.first.checked_add(index).ok_or(Fault::Overflow)?;
                        let value = *registers.get(slot).ok_or(Fault::Capacity)?;
                        let set = pin!(array_write::set(
                            host,
                            budget,
                            heap,
                            write.object,
                            index,
                            value
                        ))
                        .await?;
                        match set {
                            Set::Written => {}
                            Set::Error(error) => {
                                return Ok(CallStep::Complete(BuiltinStep::Error(error)));
                            }
                            Set::Setter(callee) => {
                                return Ok(CallStep::Call {
                                    callee,
                                    receiver: Value::Object(write.object),
                                    args: Arguments::One(value),
                                    resume: Resume(Phase::Setter(write)),
                                });
                            }
                        }
                    } else if !array_write::delete(host, budget, heap, write.object, index)? {
                        return Ok(TYPE_ERROR);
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
    items: &[Value],
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let (slots, units) = array_like::list_capacity(items.len()).ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let result = array_like::array_from_list(host, budget, &mut batch, items)?;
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
    budget.charge(host, Resource::Fuel, 1)?;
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
    let step = pin!(array_length::begin(host, budget, heap, object)).await?;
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
    budget.charge(host, Resource::Fuel, 1)?;
    let size = stable_sort::slots(resume.0.length()).ok_or(Fault::Overflow)?;
    if registers.len() != size {
        return Err(Fault::Capacity);
    }
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(error))));
        }
    };
    heap.check_value(value)?;
    let work = match resume.0 {
        Phase::Length(input, next) => {
            let step = pin!(array_length::resume(host, budget, heap, next, Ok(value))).await?;
            return input.length(step);
        }
        Phase::Prepared(sort) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            Work::Read(Read {
                sort,
                next: 0,
                count: 0,
            })
        }
        Phase::Getter(mut read) => {
            read.add(registers, value)?;
            Work::Read(read)
        }
        Phase::Compare(sort, merge, next) => {
            let step = pin!(array_compare::resume(
                host,
                budget,
                heap,
                integers,
                next,
                Ok(value)
            ))
            .await?;
            sort.compared(host, budget, registers, merge, step)?
        }
        Phase::Setter(write) => Work::Write(write),
    };
    Ok(Step::Run(
        pin!(work.run(host, budget, heap, integers, registers)).await?,
    ))
}
