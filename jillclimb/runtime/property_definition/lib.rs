//! Define a property across observable descriptor and array-length conversions.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_access::Set;
use jillclimb_binary::to_uint32;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_coerce::{PropertyName, to_number};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::{Definition, is_array_length};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Attributes(ObjectId, Value, jillclimb_descriptor_read::Resume),
    Length(ObjectId, PropertyKey, Length, jillclimb_primitive::Resume),
    Proxy(jillclimb_proxy_descriptor::Resume),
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
        mut returned: Option<(jillclimb_primitive::Resume, Value)>,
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
                pin!(jillclimb_primitive::resume(
                    host,
                    budget,
                    heap,
                    next,
                    Ok(value)
                ))
                .await?
            } else {
                pin!(jillclimb_primitive::begin(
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
        let result = pin!(jillclimb_descriptor_value::apply(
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

/// Perform `ToPropertyDescriptor` after the observable key conversions.
/// Keep the converted primitive across getters. Its spelling needs no
/// storage until a property is installed or a trap needs the key.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    name: Value,
    attributes: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(name)?;
    let Value::Object(attributes) = attributes else {
        return Ok(TYPE_ERROR);
    };
    let read = jillclimb_descriptor_read::read(host, budget, heap, attributes)?;
    pin!(attributes_read(host, budget, heap, object, name, read)).await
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
        let action = jillclimb_proxy_descriptor::Action::Define(update);
        let step = pin!(jillclimb_proxy_descriptor::begin(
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
    let result = pin!(jillclimb_descriptor_value::apply(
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
    jillclimb_proxy_trap::reflect(
        heap,
        ReflectMethod::GetOwnPropertyDescriptor,
        Arguments::Two([Value::Object(object), key.value()]),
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
            let own = jillclimb_proxy_trap::descriptor(host, budget, heap, value)?;
            let Set::Define { descriptor, .. } = Set::receiver(object, assigned, own) else {
                return Ok(complete(Definition::Rejected));
            };
            if matches!(heap.kind(object)?, ObjectKind::TypedArray { .. }) {
                return pin!(jillclimb_descriptor_value::request(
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
            let step = pin!(jillclimb_proxy_descriptor::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
        }
        Phase::Attributes(object, name, next) => {
            let read = next.read(host, budget, heap, value)?;
            pin!(attributes_read(host, budget, heap, object, name, read)).await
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
    name: Value,
    read: Read,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match read {
        Read::Invalid => Ok(TYPE_ERROR),
        Read::Intercept(next) => {
            let step = pin!(next.intercept(host, budget, heap)).await?;
            Ok(step.map_resume(|next| Resume(Phase::Attributes(object, name, next))))
        }
        Read::Getter {
            callee,
            receiver,
            resume,
        } => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: Resume(Phase::Attributes(object, name, resume)),
        }),
        Read::Complete(update) => {
            // A descriptor getter may have created the property or revoked
            // the proxy. Resolve both the spelling and the target now.
            let mut text = None;
            let name = PropertyName::new(host, budget, heap, name, &mut text)?;
            let key = match name {
                PropertyName::Existing(key) => key,
                PropertyName::Unstored(units) => {
                    let ObjectKind::Proxy { slots, .. } = heap.kind(object)? else {
                        let done =
                            pin!(install_new(host, budget, heap, object, units, update)).await?;
                        return Ok(Complete(Return(Value::Boolean(done))));
                    };
                    if slots.is_none() {
                        return Ok(TYPE_ERROR);
                    }
                    pin!(name.retain(host, budget, heap)).await?
                }
            };
            pin!(partial(host, budget, heap, object, key, update)).await
        }
    }
}

/// Apply a converted descriptor to a freshly resolved `PropertyName::Unstored`
/// after intercepting any exotic target. The name cannot be "length".
/// Virtual string characters need only an immutable compatibility check.
pub async fn install_new<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    update: Partial,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(heap.kind(object)?, ObjectKind::String(_))
        && let Some(current) = heap.own_units(host, budget, object, units)?
    {
        return Ok(update
            .apply(Some(current), false, |a, b| Ok(a.same_value(b)))?
            .is_some());
    }
    if !heap.extensible(object)? {
        return Ok(false);
    }
    pin!(heap.reserve(host, budget, 2, units.len())).await?;
    let mut batch = heap.batch();
    let key = PropertyKey::String(batch.intern(host, budget, units)?);
    batch.commit_define(host, budget, object, key, update)
}

const fn complete(result: Definition) -> CallStep<Resume> {
    Complete(match result {
        Definition::Applied => Return(Value::Boolean(true)),
        Definition::Rejected => Return(Value::Boolean(false)),
        Definition::Error(kind) => Error(kind),
    })
}
