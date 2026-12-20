//! ECMA-262 `Iterator.prototype.join`. Retain converted primitives in
//! a metered native frame and copy their spellings once into the result.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::{Acquisition, Progress, Record};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    join: Join,
    stage: Stage,
}

impl Resume {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.stage, Stage::Close(next) if next.preserves_throw())
    }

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
        budget.charge_fuel(host, 1).await?;
        let join = self.join;
        if registers.len() != join.count {
            return Err(Fault::Capacity);
        }
        let step = match self.stage {
            Stage::Text(next) => {
                pin!(jillclimb_text_primitive::resume(
                    host, budget, heap, next, result
                ))
                .await
            }
            Stage::Store(value) => return join.store(host, budget, heap, registers, result, value),
            Stage::Close(next) => return Ok(join.closing(next.resume(host, budget, heap, result)?)),
            Stage::Open(next) => {
                let first = next.resume(host, budget, heap, result)?;
                return join.request(host, budget, heap, first);
            }
            Stage::Read(next) => match next.resume(host, budget, heap, result)? {
                Progress::Done => {
                    let Some(sep) = join.separator else {
                        return Err(Fault::InvalidState);
                    };
                    let value = if registers.is_empty() {
                        jillclimb_join_text::empty(heap)
                    } else {
                        pin!(jillclimb_join_text::render(
                            host, budget, heap, sep.value, join.units, registers
                        ))
                        .await
                    }?;
                    return Ok(Step::Run(CallStep::Complete(BuiltinStep::Return(value))));
                }
                Progress::Value(value) => {
                    // Only original nullish elements are empty. If object
                    // conversion returns null or undefined, spell it out.
                    if matches!(value, Value::Null | Value::Undefined) {
                        let empty = jillclimb_join_text::empty(heap)?;
                        Ok(CallStep::Complete(BuiltinStep::Return(empty)))
                    } else {
                        pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await
                    }
                }
                Progress::Step(step) => return Ok(join.reading(step)),
            },
        }?;
        pin!(join.text(host, budget, heap, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Join {
    record: Record,
    separator: Option<Part>,
    count: usize,
    units: usize,
}

impl Join {
    /// Close on abrupt conversion, including before `GetIteratorDirect`.
    /// Failures of `IteratorStepValue` propagate without another close.
    async fn text<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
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
        let issue = match completion {
            BuiltinStep::Return(value) => {
                if let Some(text) = Text::new(value)? {
                    let width = text.units(heap.strings()?)?.len();
                    return self.accept(host, budget, heap, Part { value, width });
                }
                heap.check_value(value)?;
                Some(Diagnostic::Type(
                    "iterator join: cannot convert a symbol to text",
                ))
            }
            BuiltinStep::Error(kind) => (kind == ErrorKind::Type).then_some(Diagnostic::Type(
                "iterator join: cannot convert an object to text",
            )),
            BuiltinStep::Throw(_) => None,
        };
        let error = if let Some(issue) = issue {
            let object = pin!(issue.create(host, budget, heap)).await?;
            BuiltinStep::Throw(Value::Object(object))
        } else {
            completion
        };
        let step = self.record.close(host, budget, heap, error)?;
        Ok(self.closing(step))
    }

    fn closing(self, step: CallStep<jillclimb_iterator_record::Closing>) -> Step {
        Step::Run(step.map_resume(|next| Resume {
            join: self,
            stage: Stage::Close(next),
        }))
    }

    fn accept<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        part: Part,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(separator) = self.separator else {
            self.separator = Some(part);
            let item = Record::direct(host, budget, heap, self.record.iterator())?;
            return self.request(host, budget, heap, item);
        };
        if self.count != 0 {
            self.units = self
                .units
                .checked_add(separator.width)
                .ok_or(Fault::Overflow)?;
        }
        self.units = self.units.checked_add(part.width).ok_or(Fault::Overflow)?;
        self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Step::Prepare {
            slots: self.count,
            resume: Resume {
                join: self,
                stage: Stage::Store(part.value),
            },
        })
    }

    fn store<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
        value: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if !matches!(result, Ok(Value::Undefined)) {
            return Err(Fault::InvalidState);
        }
        *registers.last_mut().ok_or(Fault::Capacity)? = value;
        Ok(self.reading(self.record.step(host, budget, heap)?))
    }

    fn request<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        item: Acquisition,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match item {
            Acquisition::Opened(record) => {
                self.record = record;
                Ok(self.reading(record.step(host, budget, heap)?))
            }
            Acquisition::Step(step) => Ok(Step::Run(step.map_resume(|r| Resume {
                join: self,
                stage: Stage::Open(r),
            }))),
        }
    }

    fn reading(self, step: CallStep<jillclimb_iterator_record::Resume>) -> Step {
        Step::Run(step.map_resume(|next| Resume {
            join: self,
            stage: Stage::Read(next),
        }))
    }
}

/// A primitive and its measured UTF-16 width. Rendering checks the
/// retained spellings against the reserved capacity again.
#[derive(Clone, Copy, Debug)]
struct Part {
    value: Value,
    width: usize,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Open(jillclimb_iterator_record::Opening),
    Close(jillclimb_iterator_record::Closing),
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
    budget.charge_fuel(host, 1).await?;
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
    pin!(join.text(host, budget, heap, step)).await
}
