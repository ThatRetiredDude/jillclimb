//! `CompareArrayElements` for ordinary Array sorting.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Compared(Ordering),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    purpose: Purpose,
    primitive: Option<primitive::Resume>,
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Number,
    Left(Value),
    Right(Value),
}

/// A comparator must be callable. Undefined sorts after all defined
/// values without invoking the comparator or performing coercions.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    comparator: Option<ObjectId>,
    left: Value,
    right: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(left)?;
    heap.check_value(right)?;
    let a = matches!(left, Value::Undefined);
    let b = matches!(right, Value::Undefined);
    if a || b {
        return Ok(Step::Compared(a.cmp(&b)));
    }
    if let Some(callee) = comparator {
        return Ok(Step::Invoke(CallStep::Call {
            callee,
            receiver: Value::Undefined,
            args: Arguments::Two([left, right]),
            resume: Resume {
                purpose: Purpose::Number,
                primitive: None,
            },
        }));
    }
    let state = Resume {
        purpose: Purpose::Left(right),
        primitive: None,
    };
    pin!(resume(host, budget, heap, state, Ok(left))).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    heap.check_value(value)?;
    loop {
        let step = if let Some(next) = resume.primitive.take() {
            pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?
        } else {
            let hint = if matches!(resume.purpose, Purpose::Number) {
                Hint::Number
            } else {
                Hint::String
            };
            pin!(primitive::begin(host, budget, heap, value, hint)).await?
        };
        let CallStep::Complete(BuiltinStep::Return(converted)) = step else {
            return Ok(Step::Invoke(step.map_resume(|next| Resume {
                primitive: Some(next),
                ..resume
            })));
        };
        match resume.purpose {
            Purpose::Number => {
                let Some(number) = coerce::to_number(host, budget, heap, converted)? else {
                    return Ok(TYPE_ERROR);
                };
                return Ok(Step::Compared(
                    number.partial_cmp(&0.0).unwrap_or(Ordering::Equal),
                ));
            }
            Purpose::Left(right) => {
                // Reject the first symbol before the second value's
                // conversion can trigger any observable guest effects.
                if matches!(converted, Value::Symbol(_)) {
                    return Ok(TYPE_ERROR);
                }
                resume.purpose = Purpose::Right(converted);
                value = right;
            }
            Purpose::Right(left) => {
                // TODO(anp) use the BigInt store to format nonzero integers.
                let Some(left) = Text::new(left)? else {
                    return Ok(TYPE_ERROR);
                };
                let Some(right) = Text::new(converted)? else {
                    return Ok(TYPE_ERROR);
                };
                let strings = heap.strings()?;
                let order = coerce::compare_strings(
                    host,
                    budget,
                    left.units(strings)?,
                    right.units(strings)?,
                )?;
                return Ok(Step::Compared(order));
            }
        }
    }
}
