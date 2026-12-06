//! Flat ECMAScript values. Handles name slots in one running instance.
//!
//! A handle carries no authority and its constructor does not validate it.
//! Validate external references before installing them in an instance.
#![no_std]
#![forbid(unsafe_code)]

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

/// The two ECMAScript property key types.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PropertyKey {
    String(StringId),
    Symbol(SymbolId),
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
