//! Typed Wasm operands. Floating point values retain their raw bits.
#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128([u8; 16]),
    Ref(Reference),
}

impl Value {
    pub const fn i32(self) -> Result<i32, Trap> {
        if let Self::I32(value) = self {
            Ok(value)
        } else {
            Err(Trap::InvalidState)
        }
    }
    pub const fn i64(self) -> Result<i64, Trap> {
        if let Self::I64(value) = self {
            Ok(value)
        } else {
            Err(Trap::InvalidState)
        }
    }
    pub const fn f32(self) -> Result<f32, Trap> {
        if let Self::F32(value) = self {
            Ok(f32::from_bits(value))
        } else {
            Err(Trap::InvalidState)
        }
    }
    pub const fn f64(self) -> Result<f64, Trap> {
        if let Self::F64(value) = self {
            Ok(f64::from_bits(value))
        } else {
            Err(Trap::InvalidState)
        }
    }
    pub const fn v128(self) -> Result<[u8; 16], Trap> {
        if let Self::V128(value) = self {
            Ok(value)
        } else {
            Err(Trap::InvalidState)
        }
    }
    pub const fn reference(self) -> Result<Reference, Trap> {
        if let Self::Ref(value) = self {
            Ok(value)
        } else {
            Err(Trap::InvalidState)
        }
    }
}

/// Indices are local to one store. External identities are supplied by the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reference {
    Null,
    Func(usize),
    Extern(u32),
    Host(u32),
    I31(u32),
    Struct(usize),
    Array(usize),
    Exn(usize),
    InternalExtern(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trap {
    DivideByZero,
    IntegerOverflow,
    InvalidConversion,
    Unreachable,
    Null,
    MemoryBounds,
    UnalignedAtomic,
    BlockingWait,
    TableBounds,
    ArrayBounds,
    TypeMismatch,
    CastFailure,
    InvalidState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extern {
    Func(usize),
    Global(usize),
    Table(usize),
    Memory(usize),
    Tag(usize),
    Host(u32),
}
