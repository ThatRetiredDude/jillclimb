//! Ordinary ECMAScript property access. Defer guest calls to the interpreter.

#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{AttributeKind, Attributes, Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

pub use jillclimb_heap::{Selection, select, select_named};

/// Run a getter with the original receiver, even if lookup found it on a prototype.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Get {
    Value(Value),
    Getter(ObjectId),
}

impl Get {
    pub const fn from_descriptor(property: Descriptor) -> Self {
        match property.kind {
            Kind::Data { value, .. } => Self::Value(value),
            Kind::Accessor { get: None, .. } => Self::Value(Value::Undefined),
            Kind::Accessor {
                get: Some(getter), ..
            } => Self::Getter(getter),
        }
    }

    /// Pass the original receiver and no arguments to an inherited or
    /// own getter. A data property completes without a guest call.
    pub const fn step<R>(self, receiver: Value, resume: &R) -> CallStep<R>
    where
        R: Copy,
    {
        match self {
            Self::Value(value) => CallStep::Complete(BuiltinStep::Return(value)),
            Self::Getter(callee) => CallStep::Call {
                callee,
                receiver,
                args: Arguments::None,
                resume: *resume,
            },
        }
    }
}

/// The caller performs the final operation with the original key and
/// receiver. A definition must use the receiver's internal methods, including
/// any array length conversion, and propagate the result of the definition.
#[derive(Clone, Copy, Debug)]
pub enum Set {
    Reject,
    Setter(ObjectId),
    Define {
        object: ObjectId,
        descriptor: Partial,
        create: bool,
    },
}

impl Set {
    /// Resolve a setter or refusal before inspecting the receiver. Otherwise
    /// the caller must ask the receiver for its own descriptor.
    pub const fn inherited(property: Option<Descriptor>) -> Option<Self> {
        let Some(property) = property else {
            return None;
        };
        match property.kind {
            Kind::Accessor {
                set: Some(setter), ..
            } => Some(Self::Setter(setter)),
            Kind::Accessor { set: None, .. }
            | Kind::Data {
                writable: false, ..
            } => Some(Self::Reject),
            Kind::Data { writable: true, .. } => None,
        }
    }

    /// Finish a writable data assignment after the receiver's own property
    /// lookup. Its `[[DefineOwnProperty]]` decides whether creation is allowed.
    pub fn receiver(object: ObjectId, value: Value, own: Option<Attributes>) -> Self {
        match own.map(|d| d.kind) {
            Some(AttributeKind::Data { writable: true }) => Self::Define {
                object,
                descriptor: Partial::value(value),
                create: false,
            },
            None => Self::Define {
                object,
                descriptor: Descriptor::data(value).into(),
                create: true,
            },
            Some(AttributeKind::Data { writable: false } | AttributeKind::Accessor { .. }) => {
                Self::Reject
            }
        }
    }
}

/// Distinguish an absent property from any present property, even an
/// accessor without a getter.
pub fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(heap
        .lookup(host, budget, target, key)?
        .map(Get::from_descriptor))
}

/// Read an arbitrary string name without allocating a property key.
pub fn lookup_named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    name: &[u16],
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(heap
        .lookup_units(host, budget, target, name)?
        .map(Get::from_descriptor))
}

/// Look up an integer name, preserving absence and inherited getters.
pub fn indexed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    index: usize,
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut digits = [0; 20];
    let name = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    lookup_named(host, budget, heap, target, name)
}

pub fn named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    name: &[u16],
) -> Result<Get, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(lookup_named(host, budget, heap, target, name)?.unwrap_or(Get::Value(Value::Undefined)))
}

pub fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
) -> Result<Get, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(lookup(host, budget, heap, target, key)?.unwrap_or(Get::Value(Value::Undefined)))
}

/// ECMA-262 `OrdinarySetWithOwnDescriptor`. Traversal starts at `target`.
/// Data writes always belong to `receiver`, even for an inherited property.
pub fn prepare_set<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
    value: Value,
    receiver: Value,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    let own = heap.lookup(host, budget, target, key)?;
    prepare_descriptor(host, budget, heap, own, key, value, receiver)
}

/// Complete `OrdinarySetWithOwnDescriptor` after the caller resolves the
/// prototype chain. An absent descriptor defaults to a writable data property.
pub fn prepare_descriptor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    own: Option<Descriptor>,
    key: PropertyKey,
    value: Value,
    receiver: Value,
) -> Result<Set, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Some(step) = Set::inherited(own) {
        return Ok(step);
    }
    let Value::Object(object) = receiver else {
        return Ok(Set::Reject);
    };
    let current = heap.own(host, budget, object, key)?;
    if current.is_none() && !heap.extensible(object)? {
        return Ok(Set::Reject);
    }
    Ok(Set::receiver(
        object,
        value,
        current.map(Descriptor::attributes),
    ))
}

/// ECMA-262 `GetV`. A getter receives the original primitive or object.
/// A nullish receiver has no target and requires a guest `TypeError`.
pub async fn get_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(with_target(
        host,
        budget,
        heap,
        receiver,
        |budget, heap, id| { get(host, budget, heap, id, key) }
    ))
    .await
}

/// Like `GetV`, with a supplied spelling. No guest key is created.
pub async fn named_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    name: &[u16],
) -> Result<Option<Get>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(with_target(
        host,
        budget,
        heap,
        receiver,
        |budget, heap, id| { named(host, budget, heap, id, name) }
    ))
    .await
}

/// Select a stored key and discard any temporary primitive wrapper.
/// Only an existing prototype can intercept lookup through a wrapper.
pub fn select_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
) -> impl Future<Output = Result<Option<Selection>, Fault<H::Error>>>
where
    H: HeapHost,
{
    with_target(host, budget, heap, receiver, move |budget, heap, id| {
        select(host, budget, heap, id, key)
    })
}

/// Select a UTF-16 name without publishing a key or a wrapper object.
pub fn select_named_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    name: &[u16],
) -> impl Future<Output = Result<Option<Selection>, Fault<H::Error>>>
where
    H: HeapHost,
{
    with_target(host, budget, heap, receiver, move |budget, heap, id| {
        select_named(host, budget, heap, id, name)
    })
}

/// Primitive receivers can invoke inherited setters, but cannot acquire
/// data properties on the temporary lookup target.
pub async fn prepare_set_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
    value: Value,
) -> Result<Option<Set>, Fault<H::Error>>
where
    H: HeapHost,
{
    with_target(host, budget, heap, receiver, |budget, heap, id| {
        prepare_set(host, budget, heap, id, key, value, receiver)
    })
    .await
}

async fn with_target<H, T>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    read: impl FnOnce(&mut Budget, &Heap<H>, ObjectId) -> Result<T, Fault<H::Error>>,
) -> Result<Option<T>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if matches!(receiver, Value::Undefined | Value::Null) {
        return Ok(None);
    }
    let result = if let Value::Object(id) = receiver {
        read(budget, heap, id)?
    } else {
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let mut batch = heap.batch();
        let id = jillclimb_to_object::to_object_in(host, budget, &mut batch, receiver)?
            .ok_or(Fault::InvalidState)?;
        // Neither a stored accessor nor a virtual string property can
        // refer to this temporary object. Discard it before any guest call.
        read(budget, &batch, id)?
    };
    budget.check(host)?;
    Ok(Some(result))
}
