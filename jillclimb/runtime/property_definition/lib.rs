//! Define a property across observable descriptor and array-length conversions.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_access::Set;
use jillclimb_binary::to_uint32;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_coerce::{PropertyName, to_number};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::{INVALID_ARRAY_LENGTH, is_array_length};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    /// Admit a suspended descriptor before a caller handles the reply.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Phase::Length(pending, _) => pending.enter(heap).map(|_| ()),
            Phase::Attributes(_, _, next) => next.check(heap),
            Phase::Proxy(next) => next.check_heap(heap),
            Phase::Own(pending, _) | Phase::Defined(pending) => pending.enter(heap).map(|_| ()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Attributes(ObjectId, Value, jillclimb_descriptor_read::Resume),
    Length(PendingGetter<Length>, jillclimb_primitive::Resume),
    Proxy(jillclimb_proxy_descriptor::Resume),
    Own(PendingGetter<(ObjectId, Value)>, PropertyKey),
    Defined(PendingGetter<(ObjectId, Value)>),
}

#[derive(Clone, Copy, Debug)]
struct Length {
    object: ObjectId,
    key: PropertyKey,
    original: ObjectId,
    configurable: Option<bool>,
    enumerable: Option<bool>,
    writable: Option<bool>,
    first: Option<u32>,
}

impl Length {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut returned: Option<(jillclimb_primitive::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = loop {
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
                    Value::Object(self.original),
                    Hint::Number
                ))
                .await?
            };
            let Complete(Return(converted)) = step else {
                if let Complete(done) = step {
                    return Ok(Complete(done));
                }
                let pending = heap.suspend_getter(self)?;
                return Ok(step.map_resume(|next| Resume(Phase::Length(pending, next))));
            };
            let Some(number) = to_number(host, budget, heap, converted)? else {
                return Ok(TYPE_ERROR);
            };
            // ArraySetLength performs ToUint32 and then ToNumber on the
            // original value. Even NaN on the first call can lead to success.
            if let Some(expected) = self.first {
                let length = f64::from(expected);
                if number.partial_cmp(&length) != Some(Ordering::Equal) {
                    let id = pin!(INVALID_ARRAY_LENGTH.create(host, budget, heap)).await?;
                    return Ok(Complete(Throw(Value::Object(id))));
                }
                break length;
            }
            self.first = Some(to_uint32(number));
        };
        let result = pin!(jillclimb_descriptor_value::apply(
            host,
            budget,
            heap,
            self.object,
            self.key,
            Partial {
                configurable: self.configurable,
                enumerable: self.enumerable,
                change: Change::Data {
                    value: Value::Number(length),
                    writable: self.writable,
                },
            }
        ))
        .await?;
        Ok(Complete(result.reflected()))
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
        value: Value::Object(original),
        writable,
    } = update.change
        && is_array_length(heap, object, key)?
    {
        let length = Length {
            object,
            key,
            original,
            configurable: update.configurable,
            enumerable: update.enumerable,
            writable,
            first: None,
        };
        return pin!(length.advance(host, budget, heap, None)).await;
    }
    let result = pin!(jillclimb_descriptor_value::apply(
        host, budget, heap, object, key, update
    ))
    .await?;
    Ok(Complete(result.reflected()))
}

/// Inspect an exotic receiver during `OrdinarySetWithOwnDescriptor`. The
/// caller has already established that the inherited property is writable.
pub fn assign<H>(
    heap: &mut Heap<H>,
    object: ObjectId,
    key: PropertyKey,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(value)?;
    let pending = heap.suspend_getter((object, value))?;
    jillclimb_proxy_trap::own_attributes(heap, object, key, Resume(Phase::Own(pending, key)))
}

/// Publish the receiver lookup and its newly interned key together. Take
/// the receiver identity before opening a batch that can recycle slots.
pub fn assign_units<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    heap.check_value(value)?;
    let pending = heap.suspend_getter((object, value))?;
    let mut batch = heap.batch();
    let key = PropertyKey::String(batch.intern(host, budget, units)?);
    let next = Resume(Phase::Own(pending, key));
    let step = jillclimb_proxy_trap::own_attributes(&batch, object, key, next)?;
    budget.check(host)?;
    batch.commit();
    Ok(step)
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
    heap.check_payer(budget)?;
    resume.check_heap(heap)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(value) => return Ok(Complete(Throw(value))),
    };
    match resume.0 {
        Phase::Own(pending, key) => {
            let (object, assigned) = pending.enter(heap)?;
            let own = jillclimb_proxy_trap::attributes(host, budget, heap, value)?;
            let Set::Define { descriptor, .. } = Set::receiver(object, assigned, own) else {
                return Ok(Complete(Return(Value::Boolean(false))));
            };
            if matches!(heap.kind(object)?, ObjectKind::TypedArray { .. }) {
                return pin!(jillclimb_descriptor_value::request(
                    host,
                    budget,
                    heap,
                    object,
                    key,
                    descriptor,
                    Resume(Phase::Defined(pending))
                ))
                .await;
            }
            pin!(partial(host, budget, heap, object, key, descriptor)).await
        }
        Phase::Defined(_) => {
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
        Phase::Length(pending, next) => {
            let length = pending.enter(heap)?;
            pin!(length.advance(host, budget, heap, Some((next, value)))).await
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
        Read::Intercept(next) => pin!(next.intercept(host, budget, heap))
            .await
            .map(|step| step.map_resume(|next| Resume(Phase::Attributes(object, name, next)))),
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
            // A descriptor getter can revoke the proxy. Report that before
            // looking up the spelling: neither the error nor its cost should
            // reveal whether the key was already interned.
            let target = heap.kind(object)?;
            if let ObjectKind::Proxy { slots: None, .. } = target {
                return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
            }
            let mut text = None;
            let name = PropertyName::new(host, budget, heap, name, &mut text)?;
            if let PropertyName::Unstored(units) = name
                && !matches!(target, ObjectKind::Proxy { .. })
            {
                let done = pin!(install_new(host, budget, heap, object, units, update)).await?;
                return Ok(Complete(Return(Value::Boolean(done))));
            }
            let key = pin!(name.retain(host, budget, heap)).await?;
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
    if let Some(done) = without_storage(host, budget, heap, object, units, update)? {
        return Ok(done);
    }
    pin!(heap.reserve(host, budget, 2, units.len())).await?;
    let mut batch = heap.batch();
    let key = PropertyKey::String(batch.intern(host, budget, units)?);
    batch.commit_define(host, budget, object, key, update)
}

/// Keep virtual character checks off the batch installation stack.
fn without_storage<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    units: &[u16],
    update: Partial,
) -> Result<Option<bool>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(heap.kind(object)?, ObjectKind::String(_))
        && let Some(current) = heap.own_units(host, budget, object, units)?
    {
        return Ok(Some(
            update
                .apply(Some(current), false, |a, b| Ok(a.same_value(b)))?
                .is_some(),
        ));
    }
    if !heap.extensible(object)? {
        return Ok(Some(false));
    }
    Ok(None)
}
