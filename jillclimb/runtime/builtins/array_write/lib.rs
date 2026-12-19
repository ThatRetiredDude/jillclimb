//! Indexed writes by Array methods. New keys and properties are published
//! together. A setter request leaves invocation to the calling native frame.
#![no_std]

use core::pin::pin;

use jillclimb_access::Selection;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_descriptor_value::INVALID_ARRAY_LENGTH;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, index_units};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Descriptor, Kind, array_index};
use jillclimb_proxy_trap::{Reflect, ReflectKey};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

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
enum Set {
    Written,
    Rejected,
    Setter(ObjectId),
}

impl Set {
    const fn step(self, receiver: ObjectId, value: Value) -> Option<CallStep<Resume>> {
        match self {
            Self::Written => None,
            Self::Rejected => Some(TYPE_ERROR),
            Self::Setter(callee) => Some(CallStep::Call {
                callee,
                receiver: Value::Object(receiver),
                args: Arguments::One(value),
                resume: Resume::SETTER,
            }),
        }
    }

    const fn written(ok: bool) -> Self {
        if ok { Self::Written } else { Self::Rejected }
    }
}

enum Assignment {
    Ordinary(Set),
    Intercept(ObjectId),
}

enum Write {
    Done(Assignment),
    Create(Option<StringId>),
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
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
                Assignment::Ordinary(set) => Ok(set.step(object, value)),
                Assignment::Intercept(owner) => {
                    reflect_set(heap, owner, ReflectKey::Index(index), value, object)
                }
            };
        }
        Action::Delete if intercepted_delete => {
            return jillclimb_proxy_trap::reflect(
                heap,
                object,
                Reflect::DeleteProperty(ReflectKey::Index(index)),
                Resume::REFLECT,
            )
            .map(Some);
        }
        // A namespace definition reads the live export descriptor and can
        // throw on an uninitialized binding. Deletion only checks presence.
        Action::Define(value) if jillclimb_descriptor_value::requires_dispatch(kind) => {
            return pin!(define_request(
                host,
                budget,
                heap,
                object,
                index.get(),
                value
            ))
            .await
            .map(Some);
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
    heap.check_payer(budget)?;
    budget.check(host)?;
    budget.charge(host, Resource::Fuel, 1)?;
    if let ObjectKind::Array { writable, .. } = heap.kind(object)? {
        // OrdinarySet checks writability before ArraySetLength.
        if !writable {
            return Ok(Some(TYPE_ERROR));
        }
        let Ok(length) = u32::try_from(length.get()) else {
            let id = pin!(INVALID_ARRAY_LENGTH.create(host, budget, heap)).await?;
            return Ok(Some(CallStep::Complete(BuiltinStep::Throw(Value::Object(
                id,
            )))));
        };
        let written = heap.set_array_length(host, budget, object, length)?;
        return Ok((!written).then_some(TYPE_ERROR));
    }
    let units = b"length".map(u16::from);
    let value = Value::Number(length.number());
    let assignment = pin!(assign(host, budget, heap, object, &units, value)).await?;
    match assignment {
        Assignment::Ordinary(set) => Ok(set.step(object, value)),
        Assignment::Intercept(owner) => {
            // The original Reflect methods themselves have an own length.
            let key = heap
                .find(host, budget, &units)?
                .ok_or(Fault::InvalidState)?;
            reflect_set(heap, owner, PropertyKey::String(key).into(), value, object)
        }
    }
}

fn reflect_set<H>(
    heap: &Heap<H>,
    owner: ObjectId,
    key: ReflectKey,
    value: Value,
    receiver: ObjectId,
) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(heap.kind(owner)?, ObjectKind::Proxy { slots: None, .. }) {
        return Ok(Some(TYPE_ERROR));
    }

    Ok(Some(jillclimb_proxy_trap::reflect(
        heap,
        owner,
        Reflect::Set {
            key,
            value,
            receiver: Some(Value::Object(receiver)),
        },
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
    let mut slots = jillclimb_descriptor_value::SLOTS;
    let mut capacity = jillclimb_descriptor_value::UNITS;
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
    let step = pin!(jillclimb_descriptor_value::request(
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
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

/// Only an own property can prevent deletion. An absent key is never interned.
fn delete<H>(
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
    budget.charge_fuel(host, 1).await?;
    let name = match select(host, budget, heap, object, units, value)? {
        Write::Done(outcome) => return Ok(outcome),
        Write::Create(name) => name,
    };
    let written = pin!(create(host, budget, heap, object, units, name, value)).await?;
    Ok(Assignment::Ordinary(Set::written(written)))
}

// A fresh property needs no retained prototype descriptor while reserving
// or defining its own indexed slot.
fn select<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    units: &[u16],
    value: Value,
) -> Result<Write, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = heap.find(host, budget, units)?;
    let selected = if let Some(id) = name {
        jillclimb_access::select(host, budget, heap, object, PropertyKey::String(id))?
    } else {
        jillclimb_access::select_named(host, budget, heap, object, units)?
    };
    let own = match selected {
        Selection::Proxy(owner) | Selection::Indexed(owner, _) => {
            return Ok(Write::Done(Assignment::Intercept(owner)));
        }
        Selection::Namespace(_) => {
            return Ok(Write::Done(Assignment::Ordinary(Set::Rejected)));
        }
        Selection::Own(desc) => Some(desc),
        Selection::Absent => None,
    };
    if let Some(id) = name {
        let key = PropertyKey::String(id);
        match jillclimb_access::prepare_descriptor(
            host,
            budget,
            heap,
            own,
            key,
            value,
            Value::Object(object),
        )? {
            jillclimb_access::Set::Reject => {
                return Ok(Write::Done(Assignment::Ordinary(Set::Rejected)));
            }
            jillclimb_access::Set::Setter(id) => {
                return Ok(Write::Done(Assignment::Ordinary(Set::Setter(id))));
            }
            jillclimb_access::Set::Define {
                descriptor,
                create: false,
                ..
            } => {
                let written = heap.define(host, budget, object, key, descriptor)?;
                return Ok(Write::Done(Assignment::Ordinary(Set::written(written))));
            }
            jillclimb_access::Set::Define { create: true, .. } => {}
        }
    } else if let Some(desc) = own
        && !matches!(desc.kind, Kind::Data { writable: true, .. })
    {
        // A virtual index or length can also be inherited.
        return Ok(Write::Done(Assignment::Ordinary(Set::Rejected)));
    }
    Ok(Write::Create(name))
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
        && array_index(units).is_some_and(|index| index.get() >= length)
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
