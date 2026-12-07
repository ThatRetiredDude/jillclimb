//! ECMA-262 `Iterator.prototype.join`. Retain converted primitives in
//! a metered native frame and copy their spellings once into the result.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    join: Join,
    stage: Stage,
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let join = self.join;
        if registers.len() != join.count {
            return Err(Fault::Capacity);
        }
        match self.stage {
            Stage::Text(next) => {
                let step = pin!(jillclimb_text_primitive::resume(
                    host, budget, heap, next, result
                ))
                .await?;
                join.text(host, budget, heap, step)
            }
            Stage::Store(value) => {
                if !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                *registers.last_mut().ok_or(Fault::Capacity)? = value;
                let item = join.record.step(host, budget, heap)?;
                join.request(host, budget, heap, item)
            }
            Stage::Read(next) => match next.resume(host, budget, heap, result)? {
                Progress::Done => {
                    let sep = join.separator.ok_or(Fault::InvalidState)?;
                    let value = if registers.is_empty() {
                        jillclimb_join_text::empty(heap)?
                    } else {
                        pin!(jillclimb_join_text::render(
                            host, budget, heap, sep.value, join.units, registers
                        ))
                        .await?
                    };
                    Ok(Step::Run(CallStep::Complete(BuiltinStep::Return(value))))
                }
                Progress::Value(value) => {
                    // Only original nullish elements are empty. If object
                    // conversion returns null or undefined, spell it out.
                    let step = if matches!(value, Value::Null | Value::Undefined) {
                        CallStep::Complete(BuiltinStep::Return(jillclimb_join_text::empty(heap)?))
                    } else {
                        pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?
                    };
                    join.text(host, budget, heap, step)
                }
                item @ (Progress::Opened(_) | Progress::Step(_)) => {
                    join.request(host, budget, heap, item)
                }
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Join {
    record: Record,
    separator: Option<Separator>,
    count: usize,
    units: usize,
}

impl Join {
    /// Close on abrupt conversion, including before `GetIteratorDirect`.
    /// Failures of `IteratorStepValue` propagate without another close.
    fn text<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        step: CallStep<jillclimb_text_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(completion) = step else {
            return Ok(Step::Run(step.map_resume(|next| Resume {
                join: self,
                stage: Stage::Text(next),
            })));
        };
        let error = if let BuiltinStep::Return(value) = completion {
            if let Some(text) = Text::new(value)? {
                let width = text.units(heap.strings()?)?.len();
                let Some(separator) = self.separator else {
                    self.separator = Some(Separator { value, width });
                    let item = Record::direct(host, budget, heap, self.record.iterator())?;
                    return self.request(host, budget, heap, item);
                };
                if self.count != 0 {
                    self.units = self
                        .units
                        .checked_add(separator.width)
                        .ok_or(Fault::Overflow)?;
                }
                self.units = self.units.checked_add(width).ok_or(Fault::Overflow)?;
                self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                return Ok(Step::Prepare {
                    slots: self.count,
                    resume: Resume {
                        join: self,
                        stage: Stage::Store(value),
                    },
                });
            }
            TYPE_ERROR
        } else {
            completion
        };
        let item = self.record.close(host, budget, heap, error)?;
        self.request(host, budget, heap, item)
    }

    fn request<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut item: Progress,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Progress::Opened(record) = item {
            self.record = record;
            item = record.step(host, budget, heap)?;
        }
        let Progress::Step(step) = item else {
            return Err(Fault::InvalidState);
        };
        Ok(Step::Run(step.map_resume(|next| Resume {
            join: self,
            stage: Stage::Read(next),
        })))
    }
}

#[derive(Clone, Copy, Debug)]
struct Separator {
    value: Value,
    width: usize,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Text(jillclimb_text_primitive::Resume),
    Read(jillclimb_iterator_record::Resume),
    Store(Value),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(object) = call.receiver else {
        return Ok(Step::Run(CallStep::Complete(TYPE_ERROR)));
    };
    let join = Join {
        record: Record::captured(object, None),
        separator: None,
        count: 0,
        units: 0,
    };
    let separator = call.arg(0);
    let step = if matches!(separator, Value::Undefined) {
        let comma = Value::String(jillclimb_string_unit::id(u16::from(b',')));
        CallStep::Complete(BuiltinStep::Return(comma))
    } else {
        pin!(jillclimb_text_primitive::begin(
            host, budget, heap, separator
        ))
        .await?
    };
    join.text(host, budget, heap, step)
}
