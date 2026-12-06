//! Define a property across observable descriptor and array-length conversions.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use access::Set;
use binary::to_uint32;
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, CallStep, ErrorKind};
use coerce::to_number;
use descriptor_read::Read;
use descriptor_value::{Definition, is_array_length};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::ReflectMethod;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::{Change, Partial};
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Attributes(ObjectId, PropertyKey, descriptor_read::Resume),
    Length(ObjectId, PropertyKey, Length, primitive::Resume),
    Proxy(proxy_descriptor::Resume),
    Own(ObjectId, PropertyKey, Value),
    Defined,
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
                return Ok(step.map_resume(|next| Resume(Phase::Length(object, key, self, next))));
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
    if let ObjectKind::Proxy { slots, .. } = heap.kind(object)? {
        let action = proxy_descriptor::Action::Define(update);
        let step = pin!(proxy_descriptor::begin(
            host, budget, heap, slots, key, action
        ))
        .await?;
        return Ok(step.map_resume(|next| Resume(Phase::Proxy(next))));
    }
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

/// Inspect an exotic receiver during `OrdinarySetWithOwnDescriptor`. The
/// caller has already established that the inherited property is writable.
pub fn assign<H>(
    heap: &Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(value)?;
    proxy_trap::reflect(
        heap,
        ReflectMethod::GetOwnPropertyDescriptor,
        Arguments::Two([Value::Object(object), key_list::as_value(key)]),
        Resume(Phase::Own(object, key, value)),
    )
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
    match resume.0 {
        Phase::Own(object, key, assigned) => {
            let own = proxy_trap::descriptor(host, budget, heap, value)?;
            let Set::Define { descriptor, .. } = Set::receiver(object, assigned, own) else {
                return Ok(complete(Definition::Rejected));
            };
            if matches!(heap.kind(object)?, ObjectKind::TypedArray { .. }) {
                return pin!(descriptor_value::request(
                    host,
                    budget,
                    heap,
                    object,
                    key,
                    descriptor,
                    Resume(Phase::Defined)
                ))
                .await;
            }
            pin!(partial(host, budget, heap, object, key, descriptor)).await
        }
        Phase::Defined => {
            if !matches!(value, Value::Boolean(_)) {
                return Err(Fault::InvalidState);
            }
            Ok(Complete(Return(value)))
        }
        Phase::Proxy(next) => {
            let step = pin!(proxy_descriptor::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
        }
        Phase::Attributes(object, key, next) => {
            let read = next.read(host, budget, heap, value)?;
            pin!(attributes_read(host, budget, heap, object, key, read)).await
        }
        Phase::Length(object, key, length, next) => {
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
            Ok(step.map_resume(|next| Resume(Phase::Attributes(object, key, next))))
        }
        Read::Getter {
            callee,
            receiver,
            resume,
        } => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: Resume(Phase::Attributes(object, key, resume)),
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
