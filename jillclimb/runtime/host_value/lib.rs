//! Handles for values that leave a realm and may be passed back later.
#![no_std]

use core::num::NonZeroU64;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, SymbolId, Value};

/// One slot namespace between collections. The payer stays the same as
/// slots move, so it cannot identify the namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epoch(NonZeroU64);

impl Epoch {
    pub fn issue() -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
        let n = NEXT
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()?;
        NonZeroU64::new(n).map(Self)
    }
}

/// Realm operations check and renew this identity under their state lease.
/// Load or store alone cannot prevent a collection racing a slot lookup.
pub struct Epochs(AtomicU64);

impl Epochs {
    pub fn new() -> Self {
        Self(AtomicU64::new(
            Epoch::issue().map_or(0, |epoch| epoch.0.get()),
        ))
    }

    pub fn current(&self) -> Option<Epoch> {
        NonZeroU64::new(self.0.load(Relaxed)).map(Epoch)
    }

    /// Retire existing handles before any slot is moved, even if the
    /// issuer is exhausted or collection fails partway through.
    pub fn renew(&self) -> Option<Epoch> {
        let next = Epoch::issue();
        self.0.store(next.map_or(0, |epoch| epoch.0.get()), Relaxed);
        next
    }
}

impl Default for Epochs {
    fn default() -> Self {
        Self::new()
    }
}

/// Immediates are portable. Every slot, even an interned primitive, belongs
/// to one live realm. Collection and restore both expire its handles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueHandle {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(StringHandle),
    Object(ObjectHandle),
    Symbol(SymbolHandle),
    BigInt(BigIntHandle),
}

impl ValueHandle {
    /// Inspect the representation without granting authority to reuse its slot.
    pub const fn raw(self) -> Value {
        match self {
            Self::Undefined => Value::Undefined,
            Self::Null => Value::Null,
            Self::Boolean(b) => Value::Boolean(b),
            Self::Number(n) => Value::Number(n),
            Self::String(s) => Value::String(s.id),
            Self::Object(o) => Value::Object(o.id),
            Self::Symbol(s) => Value::Symbol(s.id),
            Self::BigInt(i) => Value::BigInt(i.id),
        }
    }

    pub const fn object(self) -> Option<ObjectHandle> {
        if let Self::Object(object) = self {
            Some(object)
        } else {
            None
        }
    }

    /// Select a string or symbol without coercion or a change of issuer.
    pub const fn key(self) -> Option<PropertyKeyHandle> {
        match self {
            Self::String(s) => Some(property_key(s.owner, PropertyKey::String(s.id))),
            Self::Symbol(s) => Some(property_key(s.owner, PropertyKey::Symbol(s.id))),
            Self::Undefined
            | Self::Null
            | Self::Boolean(_)
            | Self::Number(_)
            | Self::Object(_)
            | Self::BigInt(_) => None,
        }
    }
}

/// Only the interpreter can issue a slot in a live instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handle<I> {
    owner: Epoch,
    id: I,
}

impl<I: Copy> Handle<I> {
    /// The observed number can change on collection. Keep a host root if
    /// the value must survive a turn or snapshot.
    pub const fn id(self) -> I {
        self.id
    }
}

pub type ObjectHandle = Handle<ObjectId>;
pub type PropertyKeyHandle = Handle<PropertyKey>;
pub type StringHandle = Handle<StringId>;
pub type SymbolHandle = Handle<SymbolId>;
pub type BigIntHandle = Handle<BigIntId>;

impl ObjectHandle {
    pub const fn value(self) -> ValueHandle {
        ValueHandle::Object(self)
    }
}

impl PropertyKeyHandle {
    pub const fn value(self) -> ValueHandle {
        issue(self.owner, self.id.value())
    }
}

/// An admitted slice cannot change before the VM copies it into the guest
/// frame. No scratch allocation or wider guest register is required.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a>(&'a [ValueHandle]);

impl<'a> Inputs<'a> {
    pub fn new(owner: Epoch, values: &'a [ValueHandle]) -> Option<Self> {
        values
            .iter()
            .all(|v| resolve(owner, *v).is_some())
            .then_some(Self(values))
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = Value> + 'a {
        self.0.iter().copied().map(ValueHandle::raw)
    }

    pub const fn count(self) -> usize {
        self.0.len()
    }
}

pub const fn issue(owner: Epoch, value: Value) -> ValueHandle {
    match value {
        Value::Undefined => ValueHandle::Undefined,
        Value::Null => ValueHandle::Null,
        Value::Boolean(b) => ValueHandle::Boolean(b),
        Value::Number(n) => ValueHandle::Number(n),
        Value::String(id) => ValueHandle::String(Handle { owner, id }),
        Value::Object(id) => ValueHandle::Object(object(owner, id)),
        Value::Symbol(id) => ValueHandle::Symbol(Handle { owner, id }),
        Value::BigInt(id) => ValueHandle::BigInt(Handle { owner, id }),
    }
}

pub const fn object(owner: Epoch, id: ObjectId) -> ObjectHandle {
    ObjectHandle { owner, id }
}

pub const fn property_key(owner: Epoch, id: PropertyKey) -> PropertyKeyHandle {
    PropertyKeyHandle { owner, id }
}

pub fn local<I>(owner: Epoch, slot: Handle<I>) -> Option<I> {
    (owner == slot.owner).then_some(slot.id)
}

pub fn resolve(owner: Epoch, value: ValueHandle) -> Option<Value> {
    match value {
        ValueHandle::Undefined
        | ValueHandle::Null
        | ValueHandle::Boolean(_)
        | ValueHandle::Number(_) => Some(value.raw()),
        ValueHandle::String(s) => local(owner, s).map(Value::String),
        ValueHandle::Object(o) => local(owner, o).map(Value::Object),
        ValueHandle::Symbol(s) => local(owner, s).map(Value::Symbol),
        ValueHandle::BigInt(i) => local(owner, i).map(Value::BigInt),
    }
}
