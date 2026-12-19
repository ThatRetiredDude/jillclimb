//! `CompareArrayElements` for ordinary Array sorting.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Compared(Ordering),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    purpose: Purpose,
    primitive: Option<jillclimb_primitive::Resume>,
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
    integers: &BigInts<H>,
    comparator: Option<ObjectId>,
    left: Value,
    right: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge_fuel(host, 1).await?;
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
    pin!(resume(host, budget, heap, integers, state, Ok(left))).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    mut resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge_fuel(host, 1).await?;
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
            pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            let hint = if matches!(resume.purpose, Purpose::Number) {
                Hint::Number
            } else {
                Hint::String
            };
            pin!(jillclimb_primitive::begin(host, budget, heap, value, hint)).await?
        };
        let CallStep::Complete(BuiltinStep::Return(converted)) = step else {
            return Ok(Step::Invoke(step.map_resume(|next| Resume {
                primitive: Some(next),
                ..resume
            })));
        };
        match resume.purpose {
            Purpose::Number => {
                let Some(number) = jillclimb_coerce::to_number(host, budget, heap, converted)?
                else {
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
                if matches!(converted, Value::Symbol(_)) {
                    return Ok(TYPE_ERROR);
                }
                let order = pin!(compare(host, budget, heap, integers, [left, converted])).await?;
                return Ok(Step::Compared(order));
            }
        }
    }
}

/// Both string hints have completed. Stage any decimal `BigInt` spellings
/// together and discard them after comparison, including on interruption.
async fn compare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    mut values: [Value; 2],
) -> Result<Ordering, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let mut slots = 0_usize;
    let mut units = 0_usize;
    for value in values {
        if let Value::BigInt(id) = value
            && id.index() != 0
        {
            let count = jillclimb_bigint_format::capacity(
                integers.get(id)?,
                jillclimb_bigint_format::Radix::DECIMAL,
            )?;
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            units = units.checked_add(count).ok_or(Fault::Overflow)?;
        }
    }
    if slots != 0 {
        pin!(heap.reserve(host, budget, slots, units)).await?;
    }
    let mut temporary = heap.batch();
    for value in &mut values {
        if let Value::BigInt(id) = *value
            && id.index() != 0
        {
            let digits = pin!(jillclimb_bigint_format::format_in(
                host,
                budget,
                &mut temporary,
                integers.get(id)?,
                jillclimb_bigint_format::Radix::DECIMAL,
            ))
            .await?;
            *value = Value::String(digits);
        }
    }
    let [left, right] = values;
    let left = Text::new(left)?.ok_or(Fault::InvalidState)?;
    let right = Text::new(right)?.ok_or(Fault::InvalidState)?;
    let strings = temporary.strings()?;
    jillclimb_coerce::compare_strings(host, budget, left.units(strings)?, right.units(strings)?)
}
