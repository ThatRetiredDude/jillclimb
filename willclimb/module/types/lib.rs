//! Types and immediate operands in WebAssembly 3.0 binaries.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

pub use willclimb_opcode as opcode;
pub use willclimb_opcode::Opcode;

pub const EMPTY_BLOCK_TYPE: u8 = 0x40;
pub const V128_BYTES: usize = 16;
pub const PAGE_BYTES: usize = 65_536;
pub const MAX_MEMORY32_PAGES: u64 = 1 << (u32::BITS - PAGE_BYTES.trailing_zeros());

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(RefType),
}

impl ValType {
    pub const fn reference(nullable: bool, heap: HeapType) -> Self {
        Self::Ref(RefType { nullable, heap })
    }

    pub const fn defaultable(self) -> bool {
        !matches!(
            self,
            Self::Ref(RefType {
                nullable: false,
                ..
            })
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RefType {
    pub nullable: bool,
    pub heap: HeapType,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum HeapType {
    Type(u32),
    Func,
    Extern,
    Any,
    Eq,
    Struct,
    Array,
    I31,
    None,
    NoExtern,
    NoFunc,
    Exn,
    NoExn,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Block {
    Empty,
    Value(ValType),
    Type(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemArg {
    pub memory: u32,
    pub align: u32,
    pub offset: u64,
    pub lane: u8,
}

/// The natural alignment depends on the access width, which can be
/// smaller than the stack operand. Use the same width when checking
/// the declared alignment and when accessing memory at runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NaturalAlign {
    Bits8,
    Bits16,
    Bits32,
    Bits64,
    Bits128,
}

impl NaturalAlign {
    pub const fn bytes(self) -> usize {
        match self {
            Self::Bits8 => size_of::<u8>(),
            Self::Bits16 => size_of::<u16>(),
            Self::Bits32 => size_of::<u32>(),
            Self::Bits64 => size_of::<u64>(),
            Self::Bits128 => V128_BYTES,
        }
    }

    /// WebAssembly encodes alignment as the base-two logarithm of the width.
    pub const fn exponent(self) -> u32 {
        self.bytes().trailing_zeros()
    }

    pub fn lanes(self) -> Result<usize, Error> {
        V128_BYTES
            .checked_shr(self.exponent())
            .ok_or(Error::Invalid)
    }
}

/// Stack operands for non-atomic memory instructions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Load(ValType),
    Store(ValType),
    LoadLane,
    StoreLane,
}

impl Access {
    pub const fn decode(op: Opcode) -> Result<(Self, NaturalAlign), Error> {
        use NaturalAlign as Align;
        use ValType::{F32, F64, I32, I64, V128};
        Ok(match op {
            opcode::I32_LOAD => (Self::Load(I32), Align::Bits32),
            opcode::I64_LOAD => (Self::Load(I64), Align::Bits64),
            opcode::F32_LOAD => (Self::Load(F32), Align::Bits32),
            opcode::F64_LOAD => (Self::Load(F64), Align::Bits64),
            opcode::I32_LOAD8_S | opcode::I32_LOAD8_U => (Self::Load(I32), Align::Bits8),
            opcode::I32_LOAD16_S | opcode::I32_LOAD16_U => (Self::Load(I32), Align::Bits16),
            opcode::I64_LOAD8_S | opcode::I64_LOAD8_U => (Self::Load(I64), Align::Bits8),
            opcode::I64_LOAD16_S | opcode::I64_LOAD16_U => (Self::Load(I64), Align::Bits16),
            opcode::I64_LOAD32_S | opcode::I64_LOAD32_U => (Self::Load(I64), Align::Bits32),
            opcode::I32_STORE => (Self::Store(I32), Align::Bits32),
            opcode::I64_STORE => (Self::Store(I64), Align::Bits64),
            opcode::F32_STORE => (Self::Store(F32), Align::Bits32),
            opcode::F64_STORE => (Self::Store(F64), Align::Bits64),
            opcode::I32_STORE8 => (Self::Store(I32), Align::Bits8),
            opcode::I32_STORE16 => (Self::Store(I32), Align::Bits16),
            opcode::I64_STORE8 => (Self::Store(I64), Align::Bits8),
            opcode::I64_STORE16 => (Self::Store(I64), Align::Bits16),
            opcode::I64_STORE32 => (Self::Store(I64), Align::Bits32),
            opcode::V128_LOAD => (Self::Load(V128), Align::Bits128),
            opcode::V128_LOAD8X8_S
            | opcode::V128_LOAD8X8_U
            | opcode::V128_LOAD16X4_S
            | opcode::V128_LOAD16X4_U
            | opcode::V128_LOAD32X2_S
            | opcode::V128_LOAD32X2_U
            | opcode::V128_LOAD64_SPLAT
            | opcode::V128_LOAD64_ZERO => (Self::Load(V128), Align::Bits64),
            opcode::V128_LOAD8_SPLAT => (Self::Load(V128), Align::Bits8),
            opcode::V128_LOAD16_SPLAT => (Self::Load(V128), Align::Bits16),
            opcode::V128_LOAD32_SPLAT | opcode::V128_LOAD32_ZERO => {
                (Self::Load(V128), Align::Bits32)
            }
            opcode::V128_STORE => (Self::Store(V128), Align::Bits128),
            opcode::V128_LOAD8_LANE => (Self::LoadLane, Align::Bits8),
            opcode::V128_LOAD16_LANE => (Self::LoadLane, Align::Bits16),
            opcode::V128_LOAD32_LANE => (Self::LoadLane, Align::Bits32),
            opcode::V128_LOAD64_LANE => (Self::LoadLane, Align::Bits64),
            opcode::V128_STORE8_LANE => (Self::StoreLane, Align::Bits8),
            opcode::V128_STORE16_LANE => (Self::StoreLane, Align::Bits16),
            opcode::V128_STORE32_LANE => (Self::StoreLane, Align::Bits32),
            opcode::V128_STORE64_LANE => (Self::StoreLane, Align::Bits64),
            _ => return Err(Error::Invalid),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicKind {
    Notify,
    Wait,
    Load,
    Store,
    Add,
    Sub,
    And,
    Or,
    Xor,
    Exchange,
    CompareExchange,
}

/// Integer atomics repeat the same seven operand widths for each operation.
pub struct Atomic {
    pub kind: AtomicKind,
    pub ty: ValType,
    pub align: NaturalAlign,
}

impl Atomic {
    pub fn decode(op: Opcode) -> Option<Self> {
        // The threads encoding repeats these shapes in the same order
        // for every load, store and read-modify-write family.
        const SHAPES: &[(ValType, NaturalAlign)] = &[
            (ValType::I32, NaturalAlign::Bits32),
            (ValType::I64, NaturalAlign::Bits64),
            (ValType::I32, NaturalAlign::Bits8),
            (ValType::I32, NaturalAlign::Bits16),
            (ValType::I64, NaturalAlign::Bits8),
            (ValType::I64, NaturalAlign::Bits16),
            (ValType::I64, NaturalAlign::Bits32),
        ];
        const OPERATIONS: &[AtomicKind] = &[
            AtomicKind::Load,
            AtomicKind::Store,
            AtomicKind::Add,
            AtomicKind::Sub,
            AtomicKind::And,
            AtomicKind::Or,
            AtomicKind::Xor,
            AtomicKind::Exchange,
            AtomicKind::CompareExchange,
        ];
        let (kind, ty, align) = match op {
            opcode::MEMORY_ATOMIC_NOTIFY => {
                (AtomicKind::Notify, ValType::I32, NaturalAlign::Bits32)
            }
            opcode::MEMORY_ATOMIC_WAIT32 => (AtomicKind::Wait, ValType::I32, NaturalAlign::Bits32),
            opcode::MEMORY_ATOMIC_WAIT64 => (AtomicKind::Wait, ValType::I64, NaturalAlign::Bits64),
            _ => {
                let index = usize::try_from(op.offset_from(opcode::I32_ATOMIC_LOAD)?).ok()?;
                let kind = *OPERATIONS.get(index.checked_div(SHAPES.len())?)?;
                let (ty, align) = *SHAPES.get(index.checked_rem(SHAPES.len())?)?;
                (kind, ty, align)
            }
        };
        Some(Self { kind, ty, align })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Catch {
    pub tag: Option<u32>,
    pub target: u32,
    pub reference: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Immediate {
    None,
    U32(u32),
    Pair(u32, u32),
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128([u8; V128_BYTES]),
    Block(Block),
    List {
        start: usize,
        count: u32,
    },
    Try(Block, usize, u32),
    Mem(MemArg),
    Heap(HeapType),
    Cast {
        target: u32,
        from: RefType,
        to: RefType,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instruction {
    pub op: Opcode,
    pub next: usize,
    pub arg: Immediate,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Packed {
    I8,
    I16,
    Value(ValType),
}

impl Packed {
    pub const fn unpack(self) -> ValType {
        match self {
            Self::I8 | Self::I16 => ValType::I32,
            Self::Value(v) => v,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Field {
    pub ty: Packed,
    pub mutable: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Span {
    pub start: usize,
    pub len: usize,
}

impl Span {
    pub fn end(self) -> Result<usize, Error> {
        self.start.checked_add(self.len).ok_or(Error::Capacity)
    }
    pub fn slice<T>(self, s: &[T]) -> Result<&[T], Error> {
        s.get(self.start..self.end()?).ok_or(Error::Capacity)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Composite {
    Func { params: Span, results: Span },
    Struct(Span),
    Array(Field),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Type {
    pub final_: bool,
    pub supertype: Option<u32>,
    pub group: Span,
    pub kind: Composite,
    /// First equivalent index in this module.
    pub canonical: u32,
    /// Number of types in the supertype chain, including this one.
    pub depth: usize,
    /// Bound on comparisons needed to compare the whole recursion group.
    pub cost: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub shared: bool,
    pub wide: bool,
    pub min: u64,
    pub max: Option<u64>,
}

impl Bounds {
    pub const fn address(self) -> ValType {
        if self.wide {
            ValType::I64
        } else {
            ValType::I32
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Table {
    pub bounds: Bounds,
    pub ty: RefType,
    pub init: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Global {
    pub ty: ValType,
    pub mutable: bool,
    pub init: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Func {
    pub ty: u32,
    pub locals: Span,
    pub body: Option<usize>,
    pub declared: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Local {
    pub count: u32,
    pub ty: ValType,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Item {
    Func(u32),
    Global(u32),
    Table(u32),
    Memory(u32),
    Tag(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Import {
    pub module: Span,
    pub name: Span,
    pub item: Item,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Export {
    pub name: Span,
    pub item: Item,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Passive,
    Declarative,
    Active { index: u32, offset: usize },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element {
    pub ty: RefType,
    pub mode: Mode,
    pub items: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Init {
    Func(u32),
    Expr(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Data {
    pub mode: Mode,
    pub bytes: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Control {
    pub end: usize,
    pub otherwise: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Malformed,
    Invalid,
    /// Module exceeds a bound imposed by the embedding.
    Disallowed,
    Capacity,
    Allocation,
    Limit,
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WebAssembly module error: {self:?}")
    }
}

impl core::error::Error for Error {}

pub fn size(n: u32) -> Result<usize, Error> {
    usize::try_from(n).map_err(|_| Error::Capacity)
}

pub fn index(n: usize) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| Error::Capacity)
}

/// Keep the index bounded even when a loop suspends between elements.
pub fn indexed<T>(items: &[T]) -> impl Iterator<Item = (usize, &T)> {
    (0..items.len()).zip(items)
}

pub fn get<T>(slice: &[T], idx: u32) -> Result<T, Error>
where
    T: Copy,
{
    slice.get(size(idx)?).copied().ok_or(Error::Invalid)
}

pub const fn check(condition: bool) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}
