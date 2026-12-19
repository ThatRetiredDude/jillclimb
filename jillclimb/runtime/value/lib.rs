//! Flat ECMAScript values. Numeric IDs name slots in one running instance.
//!
//! Guest IDs carry no owner or service grant. Keep them with the issuing
//! instance. Collection can move or reuse a slot. Use owned handles to keep
//! host references across executions and snapshots.
#![no_std]

use core::num::NonZeroU32;

/// Rust equality compares storage identities and uses Rust floating point
/// equality. ECMAScript comparisons also depend on the contents of the heap
/// and the operation-specific rules for NaN and signed zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(StringId),
    Object(ObjectId),
    Symbol(SymbolId),
    BigInt(BigIntId),
}

impl Value {
    /// ECMAScript `SameValue`. String and `BigInt` IDs must be interned in
    /// the same instance. This operation distinguishes the two zeros.
    pub fn same_value(self, other: Self) -> bool {
        if let (Self::Number(left), Self::Number(right)) = (self, other) {
            return left.to_bits() == right.to_bits() || left.is_nan() && right.is_nan();
        }
        self == other
    }

    /// ECMAScript `SameValueZero`, subject to the same interning requirement.
    pub fn same_value_zero(self, other: Self) -> bool {
        self == other || self.same_value(other)
    }
}

/// Position in the issuing realm's retained programs. Resolution still
/// requires a verified source program and a fresh loader grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodeId(pub u32);

/// Host-selected identity of one module in a realm, stable across
/// snapshots. Equal images can still represent distinct modules.
/// This identity carries no authority to resolve a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleIdentity(pub u64);

/// Interned parts of a dynamic module request. The absence of a type
/// differs from every explicit type, including an empty string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleName {
    pub specifier: StringId,
    pub module_type: Option<StringId>,
}

impl ModuleName {
    pub const fn source(specifier: StringId) -> Self {
        Self {
            specifier,
            module_type: None,
        }
    }
}

impl From<StringId> for ModuleName {
    fn from(specifier: StringId) -> Self {
        Self::source(specifier)
    }
}

/// The two ECMAScript property key types.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PropertyKey {
    String(StringId),
    Symbol(SymbolId),
}

impl PropertyKey {
    /// Recognize an already converted key. The caller still checks the
    /// handle in its owning heap. This never performs `ToPropertyKey`.
    pub const fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::String(id) => Some(Self::String(id)),
            Value::Symbol(id) => Some(Self::Symbol(id)),
            Value::Undefined
            | Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::Object(_)
            | Value::BigInt(_) => None,
        }
    }

    pub const fn value(self) -> Value {
        match self {
            Self::String(id) => Value::String(id),
            Self::Symbol(id) => Value::Symbol(id),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ObjectId(u32);

impl ObjectId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}

/// The start of one realm's table of original objects in an instance.
/// This is internal metadata, never a guest value or a host grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RealmId(u32);

impl RealmId {
    pub const PRIMARY: Self = Self(0);

    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}

/// One live module binding shared with namespace objects. Its heap cell
/// follows the binding's name and cannot occupy slot zero.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ExportId(NonZeroU32);

impl ExportId {
    pub const fn new(index: u32) -> Option<Self> {
        match NonZeroU32::new(index) {
            Some(index) => Some(Self(index)),
            None => None,
        }
    }

    pub const fn index(self) -> u32 {
        self.0.get()
    }
}

/// A live formal parameter shared by an environment and an arguments index.
/// Its slot follows an object and property, so it cannot occupy slot zero.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ParameterId(NonZeroU32);

impl ParameterId {
    pub const fn new(index: u32) -> Option<Self> {
        match NonZeroU32::new(index) {
            Some(index) => Some(Self(index)),
            None => None,
        }
    }

    pub const fn index(self) -> u32 {
        self.0.get()
    }
}

/// One lexical class private name in a realm. Its slot belongs to the
/// declaring scope. It cannot be used as a guest value or property key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PrivateId(NonZeroU32);

impl PrivateId {
    pub const fn new(index: u32) -> Option<Self> {
        match NonZeroU32::new(index) {
            Some(index) => Some(Self(index)),
            None => None,
        }
    }

    pub const fn index(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct StringId(u32);

impl StringId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SymbolId(u32);

impl SymbolId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BigIntId(u32);

impl BigIntId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }
}
