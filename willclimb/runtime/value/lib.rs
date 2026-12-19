//! Typed Wasm operands. Floating point values retain their raw bits.
#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value<R = Reference> {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128([u8; 16]),
    Ref(R),
}

impl<R: Copy> Value<R> {
    pub fn map_ref<T>(self, f: impl FnOnce(R) -> T) -> Value<T> {
        match self {
            Self::I32(n) => Value::I32(n),
            Self::I64(n) => Value::I64(n),
            Self::F32(n) => Value::F32(n),
            Self::F64(n) => Value::F64(n),
            Self::V128(n) => Value::V128(n),
            Self::Ref(r) => Value::Ref(f(r)),
        }
    }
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
    pub const fn reference(self) -> Result<R, Trap> {
        if let Self::Ref(value) = self {
            Ok(value)
        } else {
            Err(Trap::InvalidState)
        }
    }
}

/// Store-local exception address. Raw host and snapshot indices still require
/// a store bounds check. This identifies an individual throw, not its tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExceptionId(pub usize);

/// Store-local tag address shared by all exceptions with that tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TagId(pub usize);

/// Indices are local to one store. External identities are supplied by the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reference {
    Null,
    Func(FuncAddr),
    Extern(u32),
    Host(u32),
    Eq(EqRef),
    Exn(ExceptionId),
    InternalExtern(WrappedId),
}

/// Store-local index of a wrapped eq reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WrappedId(pub usize);

/// A non-null Wasm eq reference. Aggregate indices still require a store check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EqRef {
    I31(I31),
    Struct(usize),
    Array(usize),
}

/// The canonical unsigned payload of a Wasm i31 reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct I31(u32);

impl I31 {
    /// Decode a canonical payload supplied by the host or a snapshot codec.
    pub const fn new(bits: u32) -> Option<Self> {
        if bits <= 0x7fff_ffff {
            Some(Self(bits))
        } else {
            None
        }
    }

    /// Discard the high bit as required by ref.i31.
    pub const fn from_i32(value: i32) -> Self {
        Self(value.cast_unsigned() & 0x7fff_ffff)
    }

    pub const fn unsigned(self) -> u32 {
        self.0
    }

    pub const fn signed(self) -> i32 {
        (self.0 << 1).cast_signed() >> 1
    }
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

/// A store-local function address. Its index is checked on use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct FuncAddr(pub usize);

/// A store-local global address. Its index is checked on use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct GlobalAddr(pub usize);

/// A store-local table address. Its index is checked on use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct TableAddr(pub usize);

/// A store-local memory address. Its index is checked on use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct MemoryAddr(pub usize);

/// An external with a function type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureAddr {
    Func(FuncAddr),
    Tag(TagId),
}

/// An external with a module-local value type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TypeOwner {
    Signature(SignatureAddr),
    Global(GlobalAddr),
    Table(TableAddr),
}

/// Imports may supply a host key. Exports always refer to the store.
/// A decoder keeps saved keys revoked until the host grants them again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Binding<K = u32> {
    Store(Extern),
    Host(K),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extern {
    Func(FuncAddr),
    Global(GlobalAddr),
    Table(TableAddr),
    Memory(MemoryAddr),
    Tag(TagId),
}

impl Extern {
    pub const fn func(self) -> Option<FuncAddr> {
        if let Self::Func(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
    pub const fn tag(self) -> Option<TagId> {
        if let Self::Tag(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
    pub const fn global(self) -> Option<GlobalAddr> {
        if let Self::Global(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
    pub const fn table(self) -> Option<TableAddr> {
        if let Self::Table(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
    pub const fn memory(self) -> Option<MemoryAddr> {
        if let Self::Memory(addr) = self {
            Some(addr)
        } else {
            None
        }
    }
}
