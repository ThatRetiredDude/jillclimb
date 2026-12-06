//! Indexed writes by Array methods. New keys and properties are published
//! together. A setter request leaves invocation to the calling native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Selection;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind, index_units};
use intrinsic::ReflectMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use property::{Descriptor, Kind, array_index};
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Set(Value),
    Define(Value),
    Delete,
}

/// The caller retains its iteration position and propagates any throw.
/// An ordinary setter can return any value. Protected Reflect operations
/// instead report whether the requested operation succeeded.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    checked: bool,
}

impl Resume {
    const SETTER: Self = Self { checked: false };
    const REFLECT: Self = Self { checked: true };

    /// A false result requires a guest `TypeError`, including in sloppy code.
    pub const fn accepted<E>(self, value: Value) -> Result<bool, Fault<E>> {
        if !self.checked {
            return Ok(true);
        }
        if let Value::Boolean(accepted) = value {
            Ok(accepted)
        } else {
            Err(Fault::InvalidState)
        }
    }
}

/// Strict Set. Invoke a requested setter on the original receiver with
/// the assigned value as its only argument. Ignore its normal return.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Set {
    Written,
    Error(ErrorKind),
    Setter(ObjectId),
}

impl Set {
    /// Resume after a setter's normal return. A rejection is always
    /// an abrupt completion, even for callers in non-strict code.
    pub const fn step<R>(self, receiver: ObjectId, value: Value, resume: R) -> Option<CallStep<R>>
    where
        R: Copy,
    {
        match self {
            Self::Written => None,
            Self::Error(kind) => Some(CallStep::Complete(BuiltinStep::Error(kind))),
            Self::Setter(callee) => Some(CallStep::Call {
                callee,
                receiver: Value::Object(receiver),
                args: Arguments::One(value),
                resume,
            }),
        }
    }

    const fn written(ok: bool) -> Self {
        if ok {
            Self::Written
        } else {
            Self::Error(ErrorKind::Type)
        }
    }
}

enum Assignment {
    Ordinary(Set),
    Intercept(ObjectId),
}

impl Assignment {
    const fn ordinary<E>(self) -> Result<Set, Fault<E>> {
        match self {
            Self::Ordinary(result) => Ok(result),
            Self::Intercept(_) => Err(Fault::Unsupported),
        }
    }
}

/// Perform one strict indexed write. A returned step is either abrupt or
/// needs a guest frame. An absent step means the operation has succeeded.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    action: Action,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let index = Length::new(index).ok_or(Fault::Overflow)?;
    let kind = heap.kind(object)?;
    if matches!(kind, ObjectKind::Proxy { slots: None, .. }) {
        return Ok(Some(TYPE_ERROR));
    }
    let intercepted_delete = matches!(
        kind,
        ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
    );
    let accepted = match action {
        Action::Set(value) => {
            let mut digits = [0; 20];
            let units = index_units(index.get(), &mut digits).ok_or(Fault::InvalidState)?;
            let assignment = pin!(assign(host, budget, heap, object, units, value)).await?;
            return match assignment {
                Assignment::Ordinary(set) => Ok(set.step(object, value, Resume::SETTER)),
                Assignment::Intercept(owner) => {
                    reflect_set(heap, owner, Value::Number(index.number()), value, object)
                }
            };
        }
        Action::Delete if intercepted_delete => {
            let args = Arguments::Two([Value::Object(object), Value::Number(index.number())]);
            return Ok(Some(proxy_trap::reflect(
                heap,
                ReflectMethod::DeleteProperty,
                args,
                Resume::REFLECT,
            )?));
        }
        // A namespace definition reads the live export descriptor and can
        // throw on an uninitialized binding. Deletion only checks presence.
        Action::Define(value) if descriptor_value::requires_dispatch(kind) => {
            let step = pin!(define_request(
                host,
                budget,
                heap,
                object,
                index.get(),
                value
            ))
            .await?;
            return Ok(Some(step));
        }
        Action::Delete => delete(host, budget, heap, object, index.get())?,
        Action::Define(value) => {
            pin!(define(host, budget, heap, object, index.get(), value)).await?
        }
    };
    Ok((!accepted).then_some(TYPE_ERROR))
}

/// Update length through the object's live internal method. Ordinary
/// Arrays always have their own virtual length.
pub async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    length: Length,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let value = Value::Number(length.number());
    let assignment = pin!(assign_length(host, budget, heap, object, length)).await?;
    match assignment {
        Assignment::Ordinary(set) => Ok(set.step(object, value, Resume::SETTER)),
        Assignment::Intercept(owner) => {
            // The original Reflect methods themselves have an own length.
            let key = heap
                .find(host, budget, &b"length".map(u16::from))?
                .ok_or(Fault::InvalidState)?;
            reflect_set(heap, owner, Value::String(key), value, object)
        }
    }
}

fn reflect_set<H>(
    heap: &Heap<H>,
    owner: ObjectId,
    key: Value,
    value: Value,
    receiver: ObjectId,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(heap.kind(owner)?, ObjectKind::Proxy { slots: None, .. }) {
        return Ok(Some(TYPE_ERROR));
    }
    let args = Arguments::Four([Value::Object(owner), key, value, Value::Object(receiver)]);
    Ok(Some(proxy_trap::reflect(
        heap,
        ReflectMethod::Set,
        args,
        Resume::REFLECT,
    )?))
}

async fn define_request<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    // Publish the key and sparse attributes together. A failed or dropped
    // request cannot leave the newly interned name behind.
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    let stored = heap.find(host, budget, units)?;
    let mut slots = descriptor_value::SLOTS;
    let mut capacity = descriptor_value::UNITS;
    if stored.is_none() {
        slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        capacity = capacity.checked_add(units.len()).ok_or(Fault::Overflow)?;
    }
    // The descriptor request inside the batch cannot grow either buffer.
    pin!(heap.reserve(host, budget, slots, capacity)).await?;
    let mut batch = heap.batch();
    let name = if let Some(id) = stored {
        id
    } else {
        batch.intern(host, budget, units)?
    };
    let step = pin!(descriptor_value::request(
        host,
        budget,
        &mut batch,
        object,
        PropertyKey::String(name),
        Descriptor::data(value).into(),
        Resume::REFLECT
    ))
    .await?;
    budget.check(host)?;
    batch.commit();
    Ok(step)
}

/// `CreateDataProperty` ignores inherited descriptors and replaces
/// configurable own properties with ordinary mutable data.
pub async fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    value: Value,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    let name = heap.find(host, budget, units)?;
    if let Some(id) = name {
        let key = PropertyKey::String(id);
        if heap.own(host, budget, object, key)?.is_some() {
            return heap.define(host, budget, object, key, Descriptor::data(value).into());
        }
    } else if heap.own_units(host, budget, object, units)?.is_some() {
        // An uninterned own index can only be a virtual, immutable name.
        return Ok(false);
    }
    pin!(create(host, budget, heap, object, units, name, value)).await
}

pub async fn set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
    value: Value,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    pin!(assign(host, budget, heap, object, units, value))
        .await?
        .ordinary()
}

/// Set a length already derived by the caller. Real Arrays have a
/// 32-bit virtual length. Other receivers retain the full safe integer.
pub async fn set_length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    length: Length,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(assign_length(host, budget, heap, object, length))
        .await?
        .ordinary()
}

async fn assign_length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    length: Length,
) -> Result<Assignment, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if let ObjectKind::Array { writable, .. } = heap.kind(object)? {
        // OrdinarySet checks writability before ArraySetLength.
        if !writable {
            return Ok(Assignment::Ordinary(Set::Error(ErrorKind::Type)));
        }
        let Ok(length) = u32::try_from(length.get()) else {
            return Ok(Assignment::Ordinary(Set::Error(ErrorKind::Range)));
        };
        return Ok(Assignment::Ordinary(Set::written(
            heap.set_array_length(host, budget, object, length)?,
        )));
    }
    let units = b"length".map(u16::from);
    pin!(assign(
        host,
        budget,
        heap,
        object,
        &units,
        Value::Number(length.number())
    ))
    .await
}

/// Only an own property can prevent deletion. An absent key is never interned.
pub fn delete<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    index: usize,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut digits = [0; 20];
    let units = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    if let Some(name) = heap.find(host, budget, units)? {
        return heap.delete(host, budget, object, PropertyKey::String(name));
    }
    Ok(heap.own_units(host, budget, object, units)?.is_none())
}

async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    value: Value,
) -> Result<Assignment, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let name = heap.find(host, budget, units)?;
    let selected = if let Some(id) = name {
        access::select(host, budget, heap, object, PropertyKey::String(id))?
    } else {
        access::select_named(host, budget, heap, object, units)?
    };
    let own = match selected {
        Selection::Proxy(owner) | Selection::Indexed(owner, _) => {
            return Ok(Assignment::Intercept(owner));
        }
        Selection::Namespace(_) => {
            return Ok(Assignment::Ordinary(Set::Error(ErrorKind::Type)));
        }
        Selection::Own(desc) => Some(desc),
        Selection::Absent => None,
    };
    if let Some(id) = name {
        let key = PropertyKey::String(id);
        match access::prepare_descriptor(
            host,
            budget,
            heap,
            own,
            key,
            value,
            Value::Object(object),
        )? {
            access::Set::Reject => return Ok(Assignment::Ordinary(Set::Error(ErrorKind::Type))),
            access::Set::Setter(id) => return Ok(Assignment::Ordinary(Set::Setter(id))),
            access::Set::Define {
                descriptor,
                create: false,
                ..
            } => {
                let written = heap.define(host, budget, object, key, descriptor)?;
                return Ok(Assignment::Ordinary(Set::written(written)));
            }
            access::Set::Define { create: true, .. } => {}
        }
    } else if let Some(desc) = own
        && !matches!(desc.kind, Kind::Data { writable: true, .. })
    {
        // A virtual index or length can also be inherited.
        return Ok(Assignment::Ordinary(Set::Error(ErrorKind::Type)));
    }
    let written = pin!(create(host, budget, heap, object, units, name, value)).await?;
    Ok(Assignment::Ordinary(Set::written(written)))
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    name: Option<StringId>,
    value: Value,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if !heap.extensible(object)? {
        return Ok(false);
    }
    if let ObjectKind::Array {
        length,
        writable: false,
    } = heap.kind(object)?
        && array_index(units).is_some_and(|index| index >= length)
    {
        return Ok(false);
    }
    let desc = Descriptor::data(value).into();
    if let Some(key) = name {
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        return heap.define(host, budget, object, PropertyKey::String(key), desc);
    }
    pin!(heap.reserve(host, budget, 2, units.len())).await?;
    let mut batch = heap.batch();
    let key = batch.intern(host, budget, units)?;
    batch.commit_define(host, budget, object, PropertyKey::String(key), desc)
}
