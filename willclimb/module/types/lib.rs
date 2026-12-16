//! Types and immediate operands in WebAssembly 3.0 binaries.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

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
    pub align: u32,
}

impl Atomic {
    pub fn decode(op: u32) -> Option<Self> {
        let (kind, shape) = match op {
            0xff00 => (AtomicKind::Notify, 0),
            0xff01 => (AtomicKind::Wait, 0),
            0xff02 => (AtomicKind::Wait, 1),
            0xff10..=0xff4e => {
                let n = op.checked_sub(0xff10)?;
                let kind = match n.checked_div(7)? {
                    0 => AtomicKind::Load,
                    1 => AtomicKind::Store,
                    2 => AtomicKind::Add,
                    3 => AtomicKind::Sub,
                    4 => AtomicKind::And,
                    5 => AtomicKind::Or,
                    6 => AtomicKind::Xor,
                    7 => AtomicKind::Exchange,
                    _ => AtomicKind::CompareExchange,
                };
                (kind, n.checked_rem(7)?)
            }
            _ => return None,
        };
        let ty = if matches!(shape, 0 | 2 | 3) {
            ValType::I32
        } else {
            ValType::I64
        };
        let align = match shape {
            2 | 4 => 0,
            3 | 5 => 1,
            1 => 3,
            _ => 2,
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
    V128([u8; 16]),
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
    /// Single byte opcode or prefix * 256 + extended opcode.
    pub op: u32,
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
