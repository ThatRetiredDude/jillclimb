//! Define a property across observable descriptor and array-length conversions.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use binary::to_uint32;
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, CallStep, ErrorKind};
use coerce::to_number;
use descriptor_read::Read;
use descriptor_value::{Definition, is_array_length};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::{Change, Partial};
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    object: ObjectId,
    key: PropertyKey,
    phase: Phase,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Attributes(descriptor_read::Resume),
    Length(Length, primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Length {
    update: Partial,
    first: Option<u32>,
}

impl Length {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
        key: PropertyKey,
        mut returned: Option<(primitive::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let Change::Data {
                value: Some(original),
                ..
            } = &mut self.update.change
            else {
                return Err(Fault::InvalidState);
            };
            let step = if let Some((next, value)) = returned.take() {
                pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?
            } else {
                pin!(primitive::begin(
                    host,
                    budget,
                    heap,
                    *original,
                    Hint::Number
                ))
                .await?
            };
            let Complete(Return(converted)) = step else {
                return Ok(step.map_resume(|next| Resume {
                    object,
                    key,
                    phase: Phase::Length(self, next),
                }));
            };
            let Some(number) = to_number(host, budget, heap, converted)? else {
                return Ok(TYPE_ERROR);
            };
            // ArraySetLength performs ToUint32 and then ToNumber on the
            // original value. Even NaN on the first call can lead to success.
            if let Some(expected) = self.first {
                let length = f64::from(expected);
                if number.partial_cmp(&length) != Some(Ordering::Equal) {
                    return Ok(Complete(Error(ErrorKind::Range)));
                }
                *original = Value::Number(length);
                break;
            }
            self.first = Some(to_uint32(number));
        }
        let result = pin!(descriptor_value::apply(
            host,
            budget,
            heap,
            object,
            key,
            self.update
        ))
        .await?;
        Ok(complete(result))
    }
}

/// Perform `ToPropertyDescriptor` before `[[DefineOwnProperty]]`.
/// A normal completion always contains the boolean internal method result.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    attributes: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Value::Object(attributes) = attributes else {
        return Ok(TYPE_ERROR);
    };
    let read = descriptor_read::read(host, budget, heap, attributes)?;
    pin!(attributes_read(host, budget, heap, object, key, read)).await
}

/// Define a descriptor that has already been read or prepared by assignment.
pub async fn partial<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    update: Partial,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Change::Data {
        value: Some(Value::Object(_)),
        ..
    } = update.change
        && is_array_length(heap, object, key)?
    {
        let length = Length {
            update,
            first: None,
        };
        return pin!(length.advance(host, budget, heap, object, key, None)).await;
    }
    let result = pin!(descriptor_value::apply(
        host, budget, heap, object, key, update
    ))
    .await?;
    Ok(complete(result))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(value) => return Ok(Complete(Throw(value))),
    };
    let Resume { object, key, phase } = resume;
    match phase {
        Phase::Attributes(next) => {
            let read = next.read(host, budget, heap, value)?;
            pin!(attributes_read(host, budget, heap, object, key, read)).await
        }
        Phase::Length(length, next) => {
            pin!(length.advance(host, budget, heap, object, key, Some((next, value)))).await
        }
    }
}

async fn attributes_read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    read: Read,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match read {
        Read::Invalid => Ok(TYPE_ERROR),
        Read::Intercept(next) => {
            let step = pin!(next.intercept(host, budget, heap)).await?;
            Ok(step.map_resume(|next| Resume {
                object,
                key,
                phase: Phase::Attributes(next),
            }))
        }
        Read::Getter {
            callee,
            receiver,
            resume,
        } => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: Resume {
                object,
                key,
                phase: Phase::Attributes(resume),
            },
        }),
        Read::Complete(update) => pin!(partial(host, budget, heap, object, key, update)).await,
    }
}

const fn complete(result: Definition) -> CallStep<Resume> {
    Complete(match result {
        Definition::Applied => Return(Value::Boolean(true)),
        Definition::Rejected => Return(Value::Boolean(false)),
        Definition::Error(kind) => Error(kind),
    })
}
