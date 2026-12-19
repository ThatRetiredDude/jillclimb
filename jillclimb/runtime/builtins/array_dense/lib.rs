//! Intrinsic dense Array copies. Read each selected property into the
//! native frame before publishing the complete Array in one heap batch.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter, index_units};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));

type Step = WorkStep<Phase>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    inputs: PendingGetter<Inputs>,
    phase: Phase,
}

#[derive(Clone, Copy, Debug)]
struct Inputs {
    index: Value,
    item: Value,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Receiver, Method, jillclimb_array_length::Resume),
    Index(Receiver, Length, jillclimb_primitive::Resume),
    Prepared(Cursor),
    Element(Cursor),
}

#[derive(Clone, Copy, Debug)]
pub enum Method {
    With,
    ToReversed,
}

impl Method {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        index: Value,
        receiver: Receiver,
        step: jillclimb_array_length::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(length) => length,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(Step::Run(
                    step.map_resume(|r| Phase::Length(receiver, self, r)),
                ));
            }
        };
        match self {
            Self::With => {
                let step = pin!(jillclimb_primitive::begin(
                    host,
                    budget,
                    heap,
                    index,
                    Hint::Number
                ))
                .await?;
                replacement(host, budget, heap, receiver, length, step)
            }
            Self::ToReversed if length.get() == 0 => {
                let result = pin!(jillclimb_array_species::array_create(
                    host, budget, heap, 0, None
                ))
                .await?;
                Ok(Step::Run(CallStep::Complete(result)))
            }
            Self::ToReversed => Ok(Cursor::prepare(receiver, length, Order::Reverse)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    receiver: Receiver,
    length: usize,
    written: usize,
    order: Order,
}

impl Cursor {
    fn prepare(receiver: Receiver, length: Length, order: Order) -> Step {
        let length = length.get();
        if u32::try_from(length).is_err() {
            return RANGE_ERROR;
        }
        let cursor = Self {
            receiver,
            length,
            written: 0,
            order,
        };
        Step::Prepare {
            slots: length,
            resume: Phase::Prepared(cursor),
        }
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        item: Value,
        registers: &mut [Value],
        mut returned: Option<Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while self.written < self.length {
            budget.charge_fuel(host, 1).await?;
            let value = if let Some(value) = returned.take() {
                value
            } else if matches!(self.order, Order::Replace(index) if index == self.written) {
                item
            } else {
                let index = match self.order {
                    Order::Reverse => self
                        .length
                        .checked_sub(self.written)
                        .and_then(|n| n.checked_sub(1))
                        .ok_or(Fault::InvalidState)?,
                    Order::Replace(_) => self.written,
                };
                let mut digits = [0; 20];
                let key = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
                let step = pin!(self.receiver.get(host, budget, heap, key)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(Step::Run(step.map_resume(|()| Phase::Element(self))));
                };
                value
            };
            *registers.get_mut(self.written).ok_or(Fault::Capacity)? = value;
            self.written = self.written.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
        let result = pin!(jillclimb_array_species::array_from_values(
            host, budget, heap, registers, prototype
        ))
        .await?;
        Ok(Step::Run(CallStep::Complete(result)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Order {
    Reverse,
    Replace(usize),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    }
    let Some(mut receiver) = Receiver::new(call.receiver) else {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    };
    let step = pin!(jillclimb_array_length::of(
        host,
        budget,
        heap,
        &mut receiver
    ))
    .await?;
    let index = call.arg(0);
    let step = pin!(method.length(host, budget, heap, index, receiver, step)).await?;
    if let Step::Run(CallStep::Complete(done)) = step {
        return Ok(WorkStep::Run(CallStep::Complete(done)));
    }
    let inputs = heap.suspend_getter(Inputs {
        index,
        item: call.arg(1),
    })?;
    Ok(step.map_resume(|phase| Resume { inputs, phase }))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let inputs = resume.inputs.enter(heap)?;
    heap.check_payer(budget)?;
    let bind = |phase| Resume {
        inputs: resume.inputs,
        phase,
    };
    budget.charge_fuel(host, 1).await?;
    let slots = match resume.phase {
        Phase::Length(..) | Phase::Index(..) => 0,
        Phase::Prepared(cursor) | Phase::Element(cursor) => cursor.length,
    };
    if registers.len() != slots {
        return Err(Fault::Capacity);
    }
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
                reason,
            ))));
        }
    };
    heap.check_value(value)?;
    let (cursor, returned) = match resume.phase {
        Phase::Length(receiver, method, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            let step =
                pin!(method.length(host, budget, heap, inputs.index, receiver, step)).await?;
            return Ok(step.map_resume(bind));
        }
        Phase::Index(receiver, length, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return Ok(replacement(host, budget, heap, receiver, length, step)?.map_resume(bind));
        }
        Phase::Prepared(cursor) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            (cursor, None)
        }
        Phase::Element(cursor) => (cursor, Some(value)),
    };
    let step = pin!(cursor.run(host, budget, heap, inputs.item, registers, returned)).await?;
    Ok(step.map_resume(bind))
}

fn replacement<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: Receiver,
    length: Length,
    step: CallStep<jillclimb_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Run(
            step.map_resume(|r| Phase::Index(receiver, length, r)),
        ));
    };
    let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    };
    let Some(index) = length.relative_index(jillclimb_binary::to_integer_saturating(number)) else {
        return Ok(RANGE_ERROR);
    };
    Ok(Cursor::prepare(receiver, length, Order::Replace(index)))
}
