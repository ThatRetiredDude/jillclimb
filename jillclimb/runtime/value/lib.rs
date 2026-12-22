//! Flat ECMAScript values. Numeric IDs name slots in one running instance.
//!
//! IDs grant no authority. Nonzero integers also identify their table. Keep them with the issuing
//! instance. Collection can move or reuse a slot. Use owned handles to keep
//! host references across executions and snapshots.
#![no_std]

use core::num::NonZeroU32;

pub use jillclimb_integer_id::{BigIntId, BigIntSpace, IntegerCounter, IntegerIssuer};

/// Rust equality compares storage identities and follows Rust floating-point
/// equality. ECMAScript comparisons also depend on the contents of the heap
/// and the operation-specific rules for NaN and signed zero.
#[derive(Clone, Copy, Debug, Default)]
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
    /// True if one local value can stand in for the other in lossless storage.
    /// Host handles preserve all number bits, including NaN payloads.
    pub fn same_representation(self, other: Self) -> bool {
        self.compare(other, |left, right| left.to_bits() == right.to_bits())
    }

    /// ECMAScript `SameValue`. String and `BigInt` IDs must be interned in
    /// the same instance. This operation distinguishes the two zeros.
    pub fn same_value(self, other: Self) -> bool {
        self.compare(other, |left, right| {
            NumberKey::signed(left) == NumberKey::signed(right)
        })
    }

    /// ECMAScript `SameValueZero`, subject to the same interning requirement.
    pub fn same_value_zero(self, other: Self) -> bool {
        match self {
            Self::Undefined => matches!(other, Self::Undefined),
            Self::Null => matches!(other, Self::Null),
            Self::Boolean(x) => matches!(other, Self::Boolean(y) if x == y),
            Self::Number(x) => {
                matches!(other, Self::Number(y) if NumberKey::class(x) == NumberKey::class(y))
            }
            Self::String(x) => matches!(other, Self::String(y) if x == y),
            Self::Object(x) => matches!(other, Self::Object(y) if x == y),
            Self::Symbol(x) => matches!(other, Self::Symbol(y) if x == y),
            Self::BigInt(x) => matches!(other, Self::BigInt(y) if x == y),
        }
    }

    /// Only a pair of numbers can differ from the collection equivalence.
    fn compare(self, other: Self, numbers: impl FnOnce(f64, f64) -> bool) -> bool {
        if let (Self::Number(x), Self::Number(y)) = (self, other) {
            return numbers(x, y);
        }
        self.same_value_zero(other)
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.compare(*other, NumberKey::strict)
    }
}

/// One numeric `SameValueZero` class for equality and collection indexing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NumberKey(u64);

impl NumberKey {
    const NAN: Self = Self(f64::NAN.to_bits());

    pub const fn class(number: f64) -> Self {
        Self::signed(number).0
    }

    /// The negative-zero bit refines the collection class for `SameValue`.
    /// Classify the magnitude without evaluating signaling NaNs or subnormals.
    const fn signed(number: f64) -> (Self, bool) {
        let bits = number.to_bits();
        let sign = (-0.0_f64).to_bits();
        if bits & !sign > f64::INFINITY.to_bits() {
            (Self::NAN, false)
        } else if bits == sign {
            (Self(0), true)
        } else {
            (Self(bits), false)
        }
    }

    fn strict(left: f64, right: f64) -> bool {
        let key = Self::class(left);
        key != Self::NAN && key == Self::class(right)
    }

    pub const fn bits(self) -> u64 {
        self.0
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
