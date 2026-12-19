//! Types and immediate operands in WebAssembly 3.0 binaries.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;
use core::num::{NonZeroU8, NonZeroU16, NonZeroU32, NonZeroUsize};

pub use willclimb_opcode as opcode;
pub use willclimb_opcode::Opcode;

// One table associates each opcode with an exhaustive operation, stack
// type and access width. Execution never needs the original opcode.
macro_rules! memory_ops {
    ($kind:ident { $($opcode:ident => $variant:ident($ty:ident, $width:ident),)+ }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $kind {
            $( $variant, )+
        }

        impl $kind {
            const fn decode(op: Opcode) -> Option<Self> {
                match op {
                    $( opcode::$opcode => Some(Self::$variant), )+
                    _ => None,
                }
            }

            pub const fn shape(self) -> (ValType, NaturalAlign) {
                match self {
                    $( Self::$variant => (ValType::$ty, NaturalAlign::$width), )+
                }
            }
        }
    };
}

pub const NOTIFY_WIDTH: AtomicWidth = AtomicWidth::I32;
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
    pub offset: u64,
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

/// Only memory operations that execute inside the interpreter. Atomic
/// notification can suspend into the host and has its own immediate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Load(Load),
    Store(Store),
    LoadLane(MemoryLane),
    StoreLane(MemoryLane),
    Atomic(Atomic),
}

impl Access {
    /// Parse the instruction-specific invariants before exposing a memory
    /// operation. The address type and memory index still require module context.
    pub fn decode(op: Opcode, align: u32, lane: Option<u8>) -> Result<Self, Error> {
        let access = if let Some(index) = lane {
            match op {
                opcode::V128_LOAD8_LANE => {
                    Self::LoadLane(MemoryLane::new(NaturalAlign::Bits8, index)?)
                }
                opcode::V128_LOAD16_LANE => {
                    Self::LoadLane(MemoryLane::new(NaturalAlign::Bits16, index)?)
                }
                opcode::V128_LOAD32_LANE => {
                    Self::LoadLane(MemoryLane::new(NaturalAlign::Bits32, index)?)
                }
                opcode::V128_LOAD64_LANE => {
                    Self::LoadLane(MemoryLane::new(NaturalAlign::Bits64, index)?)
                }
                opcode::V128_STORE8_LANE => {
                    Self::StoreLane(MemoryLane::new(NaturalAlign::Bits8, index)?)
                }
                opcode::V128_STORE16_LANE => {
                    Self::StoreLane(MemoryLane::new(NaturalAlign::Bits16, index)?)
                }
                opcode::V128_STORE32_LANE => {
                    Self::StoreLane(MemoryLane::new(NaturalAlign::Bits32, index)?)
                }
                opcode::V128_STORE64_LANE => {
                    Self::StoreLane(MemoryLane::new(NaturalAlign::Bits64, index)?)
                }
                _ => return Err(Error::Invalid),
            }
        } else if let Some(load) = Load::decode(op) {
            Self::Load(load)
        } else if let Some(store) = Store::decode(op) {
            Self::Store(store)
        } else if let Some(atomic) = Atomic::decode(op) {
            Self::Atomic(atomic)
        } else {
            return Err(Error::Invalid);
        };
        let natural = access.natural().exponent();
        if align > natural || (matches!(access, Self::Atomic(_)) && align != natural) {
            return Err(Error::Invalid);
        }
        Ok(access)
    }

    pub const fn natural(self) -> NaturalAlign {
        match self {
            Self::Load(load) => load.shape().1,
            Self::Store(store) => store.shape().1,
            Self::LoadLane(lane) | Self::StoreLane(lane) => lane.width,
            Self::Atomic(spec) => spec.width().align(),
        }
    }
}

/// A lane and its width are inseparable: widening a lane after checking
/// its index could select bytes outside the vector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryLane {
    width: NaturalAlign,
    index: u8,
}

impl MemoryLane {
    fn new(width: NaturalAlign, index: u8) -> Result<Self, Error> {
        if usize::from(index) >= width.lanes()? {
            return Err(Error::Invalid);
        }
        Ok(Self { width, index })
    }

    pub fn select(self, vector: &mut [u8; V128_BYTES]) -> Option<&mut [u8]> {
        vector
            .chunks_exact_mut(self.width.bytes())
            .nth(usize::from(self.index))
    }
}

memory_ops! { Load {
    I32_LOAD => I32(I32, Bits32),
    I64_LOAD => I64(I64, Bits64),
    F32_LOAD => F32(F32, Bits32),
    F64_LOAD => F64(F64, Bits64),
    I32_LOAD8_S => I32Bits8S(I32, Bits8),
    I32_LOAD8_U => I32Bits8U(I32, Bits8),
    I32_LOAD16_S => I32Bits16S(I32, Bits16),
    I32_LOAD16_U => I32Bits16U(I32, Bits16),
    I64_LOAD8_S => I64Bits8S(I64, Bits8),
    I64_LOAD8_U => I64Bits8U(I64, Bits8),
    I64_LOAD16_S => I64Bits16S(I64, Bits16),
    I64_LOAD16_U => I64Bits16U(I64, Bits16),
    I64_LOAD32_S => I64Bits32S(I64, Bits32),
    I64_LOAD32_U => I64Bits32U(I64, Bits32),
    V128_LOAD => V128(V128, Bits128),
    V128_LOAD8X8_S => V128Bits8x8S(V128, Bits64),
    V128_LOAD8X8_U => V128Bits8x8U(V128, Bits64),
    V128_LOAD16X4_S => V128Bits16x4S(V128, Bits64),
    V128_LOAD16X4_U => V128Bits16x4U(V128, Bits64),
    V128_LOAD32X2_S => V128Bits32x2S(V128, Bits64),
    V128_LOAD32X2_U => V128Bits32x2U(V128, Bits64),
    V128_LOAD64_SPLAT => V128Bits64Splat(V128, Bits64),
    V128_LOAD64_ZERO => V128Bits64Zero(V128, Bits64),
    V128_LOAD8_SPLAT => V128Bits8Splat(V128, Bits8),
    V128_LOAD16_SPLAT => V128Bits16Splat(V128, Bits16),
    V128_LOAD32_SPLAT => V128Bits32Splat(V128, Bits32),
    V128_LOAD32_ZERO => V128Bits32Zero(V128, Bits32),
}}

memory_ops! { Store {
    I32_STORE => I32(I32, Bits32),
    I64_STORE => I64(I64, Bits64),
    F32_STORE => F32(F32, Bits32),
    F64_STORE => F64(F64, Bits64),
    I32_STORE8 => I32Bits8(I32, Bits8),
    I32_STORE16 => I32Bits16(I32, Bits16),
    I64_STORE8 => I64Bits8(I64, Bits8),
    I64_STORE16 => I64Bits16(I64, Bits16),
    I64_STORE32 => I64Bits32(I64, Bits32),
    V128_STORE => V128(V128, Bits128),
}}

/// Wait instructions have fixed widths. Only integer operations use the
/// repeating groups of seven widths in the threads encoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Atomic {
    Wait32,
    Wait64,
    Integer(AtomicKind, AtomicWidth),
}

impl Atomic {
    fn decode(op: Opcode) -> Option<Self> {
        const SHAPES: &[AtomicWidth] = &[
            AtomicWidth::I32,
            AtomicWidth::I64,
            AtomicWidth::I32Packed8,
            AtomicWidth::I32Packed16,
            AtomicWidth::I64Packed8,
            AtomicWidth::I64Packed16,
            AtomicWidth::I64Packed32,
        ];
        const OPERATIONS: &[AtomicKind] = &[
            AtomicKind::Load,
            AtomicKind::Store,
            AtomicKind::Update(AtomicUpdate::Add),
            AtomicKind::Update(AtomicUpdate::Sub),
            AtomicKind::Update(AtomicUpdate::And),
            AtomicKind::Update(AtomicUpdate::Or),
            AtomicKind::Update(AtomicUpdate::Xor),
            AtomicKind::Update(AtomicUpdate::Exchange),
            AtomicKind::CompareExchange,
        ];
        Some(match op {
            opcode::MEMORY_ATOMIC_WAIT32 => Self::Wait32,
            opcode::MEMORY_ATOMIC_WAIT64 => Self::Wait64,
            _ => {
                let index = usize::try_from(op.offset_from(opcode::I32_ATOMIC_LOAD)?).ok()?;
                let kind = *OPERATIONS.get(index.checked_div(SHAPES.len())?)?;
                let width = *SHAPES.get(index.checked_rem(SHAPES.len())?)?;
                Self::Integer(kind, width)
            }
        })
    }

    pub const fn width(self) -> AtomicWidth {
        match self {
            Self::Wait32 => AtomicWidth::I32,
            Self::Wait64 => AtomicWidth::I64,
            Self::Integer(_, width) => width,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicKind {
    Load,
    Store,
    Update(AtomicUpdate),
    CompareExchange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicUpdate {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Exchange,
}

/// The memory word is at most as wide as the integer on the operand stack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AtomicWidth {
    I32,
    I64,
    I32Packed8,
    I32Packed16,
    I64Packed8,
    I64Packed16,
    I64Packed32,
}

impl AtomicWidth {
    pub const fn ty(self) -> ValType {
        match self {
            Self::I32 | Self::I32Packed8 | Self::I32Packed16 => ValType::I32,
            Self::I64 | Self::I64Packed8 | Self::I64Packed16 | Self::I64Packed32 => ValType::I64,
        }
    }

    pub const fn align(self) -> NaturalAlign {
        match self {
            Self::I32Packed8 | Self::I64Packed8 => NaturalAlign::Bits8,
            Self::I32Packed16 | Self::I64Packed16 => NaturalAlign::Bits16,
            Self::I32 | Self::I64Packed32 => NaturalAlign::Bits32,
            Self::I64 => NaturalAlign::Bits64,
        }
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
    Mem(MemArg, Access),
    Notify(MemArg),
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
    pub inheritance: Inheritance,
    pub group: Span,
    pub kind: Composite,
    /// First equivalent index in this module.
    pub canonical: u32,
    /// Absolute byte offset of the composite's member declarations.
    pub members: usize,
    /// Both depth and group cost are bounded by the u32 type section
    /// length. Each type in a supertype chain consumes a source byte.
    pub depth: u32,
    /// Encoded bytes through this member. The last member supplies the
    /// whole comparison cost without patching an earlier host row.
    pub group_bytes: NonZeroU32,
}

/// Keep finality with the optional parent. This leaves room for the
/// absolute source offset on 32-bit and 64-bit hosts alike.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Inheritance {
    Root { final_: bool },
    Derived { final_: bool, parent: u32 },
}

impl Inheritance {
    pub const fn new(final_: bool, parent: Option<u32>) -> Self {
        match parent {
            None => Self::Root { final_ },
            Some(parent) => Self::Derived { final_, parent },
        }
    }

    pub const fn is_final(self) -> bool {
        match self {
            Self::Root { final_ } | Self::Derived { final_, .. } => final_,
        }
    }

    pub const fn parent(self) -> Option<u32> {
        match self {
            Self::Root { .. } => None,
            Self::Derived { parent, .. } => Some(parent),
        }
    }
}

pub trait LimitKind: Copy + Eq {
    const MAX32: u64;
    const MAX64: u64;

    fn maximum(self) -> Option<u64>;
    fn shared(self) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds<K> {
    kind: K,
    wide: bool,
    min: u64,
}

impl<K: LimitKind> Bounds<K> {
    fn checked(kind: K, wide: bool, min: u64) -> Result<Self, Error> {
        let ceiling = if wide { K::MAX64 } else { K::MAX32 };
        check(min <= ceiling && kind.maximum().is_none_or(|n| min <= n && n <= ceiling))?;
        Ok(Self { kind, wide, min })
    }

    pub const fn wide(self) -> bool {
        self.wide
    }

    pub const fn minimum(self) -> u64 {
        self.min
    }

    pub fn maximum(self) -> Option<u64> {
        self.kind.maximum()
    }

    /// Growth and restore must respect the address space even without a declared maximum.
    pub fn ceiling(self) -> u64 {
        match self.maximum() {
            Some(n) => n,
            None if self.wide => K::MAX64,
            None => K::MAX32,
        }
    }

    /// Compare in the declaration's domain even if its ceiling exceeds the host address space.
    pub fn contains(self, count: usize) -> bool {
        u64::try_from(count).is_ok_and(|n| n >= self.minimum() && n <= self.ceiling())
    }

    pub fn same_kind(self, other: Self) -> bool {
        self.wide == other.wide && self.kind.shared() == other.kind.shared()
    }

    pub const fn address(self) -> ValType {
        if self.wide {
            ValType::I64
        } else {
            ValType::I32
        }
    }
}

/// Limits on a memory are measured in pages. Shared memories always have a maximum.
pub type MemoryBounds = Bounds<MemoryPages>;

impl MemoryBounds {
    pub fn new(wide: bool, min: u64, max: Option<u64>) -> Result<Self, Error> {
        Self::checked(
            max.map_or(MemoryPages::Unbounded, MemoryPages::Private),
            wide,
            min,
        )
    }

    pub fn new_shared(wide: bool, min: u64, max: u64) -> Result<Self, Error> {
        Self::checked(MemoryPages::Shared(max), wide, min)
    }

    pub fn shared(self) -> bool {
        self.kind.shared()
    }
}

/// A memory type is independent of whether its definition is exported.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Memory {
    kind: IndexedPages,
    wide: bool,
    min: u64,
    export: Option<ExportOrdinal>,
}

impl Memory {
    pub const fn new(index: u32, bounds: MemoryBounds) -> Self {
        let Bounds { kind, wide, min } = bounds;
        Self {
            kind: match kind {
                MemoryPages::Unbounded => IndexedPages::Unbounded(index),
                MemoryPages::Private(max) => IndexedPages::Private(index, max),
                MemoryPages::Shared(max) => IndexedPages::Shared(index, max),
            },
            wide,
            min,
            export: None,
        }
    }

    pub const fn bounds(self) -> MemoryBounds {
        Bounds {
            kind: match self.kind {
                IndexedPages::Unbounded(_) => MemoryPages::Unbounded,
                IndexedPages::Private(_, max) => MemoryPages::Private(max),
                IndexedPages::Shared(_, max) => MemoryPages::Shared(max),
            },
            wide: self.wide,
            min: self.min,
        }
    }

    pub const fn check_slot(&self, slot: u32) -> Result<(), Error> {
        let (IndexedPages::Unbounded(index)
        | IndexedPages::Private(index, _)
        | IndexedPages::Shared(index, _)) = self.kind;
        if index != slot {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    pub fn expose(&mut self, slot: u32, export: usize) -> Result<(), Error> {
        self.check_slot(slot)?;
        self.export = Some(ExportOrdinal::new(export)?);
        Ok(())
    }

    pub fn export(self) -> Option<usize> {
        self.export?.index()
    }
}

// Keep the original ordinal beside the maximum in the space already
// charged for MemoryPages. Two memories may have identical limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IndexedPages {
    Unbounded(u32),
    Private(u32, u64),
    Shared(u32, u64),
}

const _: [(); size_of::<Memory>()] = [(); size_of::<MemoryBounds>()];

/// Limits on a table are measured in elements. Tables cannot be shared.
pub type TableBounds = Bounds<TableElements>;

impl TableBounds {
    pub fn new(wide: bool, min: u64, max: Option<u64>) -> Result<Self, Error> {
        Self::checked(TableElements(max), wide, min)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryPages {
    Unbounded,
    Private(u64),
    Shared(u64),
}

impl LimitKind for MemoryPages {
    const MAX32: u64 = MAX_MEMORY32_PAGES;
    const MAX64: u64 = 1 << (u64::BITS - PAGE_BYTES.trailing_zeros());

    fn maximum(self) -> Option<u64> {
        match self {
            Self::Unbounded => None,
            Self::Private(n) | Self::Shared(n) => Some(n),
        }
    }

    fn shared(self) -> bool {
        matches!(self, Self::Shared(_))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TableElements(Option<u64>);

impl LimitKind for TableElements {
    const MAX32: u64 = u64::MAX >> u32::BITS;
    const MAX64: u64 = u64::MAX;

    fn maximum(self) -> Option<u64> {
        self.0
    }

    fn shared(self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Table {
    pub bounds: TableBounds,
    pub ty: RefType,
    pub init: TableInit,
    export: Option<ExportOrdinal>,
}

impl Table {
    pub const fn new(ty: RefType, bounds: TableBounds, init: TableInit) -> Self {
        Self {
            ty,
            bounds,
            init,
            export: None,
        }
    }

    pub fn expose(&mut self, export: usize) -> Result<(), Error> {
        self.export = Some(ExportOrdinal::new(export)?);
        Ok(())
    }

    pub fn export(&self) -> Option<usize> {
        self.export?.index()
    }
}

const _: [(); size_of::<Table>()] = [(); size_of::<(TableBounds, RefType, TableInit)>()];

/// Imports and implicit null initializers identify the table type in the
/// binary. Explicit initializers identify their first instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableInit {
    Import(usize),
    Null(usize),
    Expr(usize),
}

impl TableInit {
    pub const fn offset(self) -> usize {
        match self {
            Self::Import(pc) | Self::Null(pc) | Self::Expr(pc) => pc,
        }
    }
}

const _: [(); size_of::<TableInit>()] = [(); size_of::<Option<usize>>()];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Global {
    ty: GlobalType,
    origin: Declaration,
    export: Option<ExportOrdinal>,
}

impl Global {
    pub fn imported(slot: u32, ty: ValType, mutable: bool) -> Result<Self, Error> {
        Ok(Self::new(ty, mutable, Declaration::imported(slot)?))
    }

    const fn new(ty: ValType, mutable: bool, origin: Declaration) -> Self {
        Self {
            ty: if mutable {
                GlobalType::Mutable(ty)
            } else {
                GlobalType::Immutable(ty)
            },
            origin,
            export: None,
        }
    }

    pub fn defined(
        ty: ValType,
        mutable: bool,
        pc: usize,
        roots: &GlobalRoots,
    ) -> Result<Self, Error> {
        let source = roots.inputs();
        let mut global = Self::new(ty, mutable, Declaration::defined(pc)?);
        if !mutable && ty == ValType::I32 {
            global.ty = GlobalType::I32(source);
        }
        if !mutable && ty == ValType::I64 {
            global.ty = GlobalType::I64(source);
        }
        if !mutable && let ValType::Ref(reference) = ty {
            if matches!(roots.prior, Operand::Immediate | Operand::WrappedImmediate) {
                global.ty = GlobalType::Immediate(reference, source);
            } else if matches!(roots.prior, Operand::Converted) {
                global.ty = GlobalType::Converted(reference);
            }
        }
        if !mutable
            && let Operand::Fresh(root) | Operand::Wrapped(root) = roots.prior
            && let ValType::Ref(RefType { nullable, heap }) = ty
        {
            global.ty = match heap {
                HeapType::Type(i) if nullable => GlobalType::Nullable(i, root),
                HeapType::Type(i) => GlobalType::Typed(i, root),
                HeapType::Any => GlobalType::Any(nullable, root),
                HeapType::Extern => GlobalType::Extern(nullable, root),
                HeapType::Eq => GlobalType::Eq(nullable, root),
                HeapType::Struct => GlobalType::Struct(nullable, root),
                HeapType::Array => GlobalType::Array(nullable, root),
                // Other declarations cannot admit a fresh GC allocation.
                // Keep the declaration for ordinary type validation.
                HeapType::Func
                | HeapType::I31
                | HeapType::None
                | HeapType::NoExtern
                | HeapType::NoFunc
                | HeapType::Exn
                | HeapType::NoExn => GlobalType::Immutable(ty),
            };
        }
        Ok(global)
    }

    pub const fn mutable(self) -> bool {
        matches!(self.ty, GlobalType::Mutable(_))
    }

    pub const fn ty(self) -> ValType {
        match self.ty {
            GlobalType::Mutable(ty) | GlobalType::Immutable(ty) => ty,
            GlobalType::I32(_) => ValType::I32,
            GlobalType::I64(_) => ValType::I64,
            GlobalType::Immediate(r, _) | GlobalType::Converted(r) => ValType::Ref(r),
            GlobalType::Typed(i, _) => ValType::reference(false, HeapType::Type(i)),
            GlobalType::Nullable(i, _) => ValType::reference(true, HeapType::Type(i)),
            GlobalType::Any(nullable, _) => ValType::reference(nullable, HeapType::Any),
            GlobalType::Extern(nullable, _) => ValType::reference(nullable, HeapType::Extern),
            GlobalType::Eq(nullable, _) => ValType::reference(nullable, HeapType::Eq),
            GlobalType::Struct(nullable, _) => ValType::reference(nullable, HeapType::Struct),
            GlobalType::Array(nullable, _) => ValType::reference(nullable, HeapType::Array),
        }
    }

    /// Inverse reference conversions preserve the immediate. The validated
    /// result type determines whether it still occupies a wrapper slot.
    pub const fn scalar_initializer(self) -> Option<ScalarInitializer> {
        let Some(init) = self.init() else {
            return None;
        };
        match self.ty {
            GlobalType::Immediate(
                RefType {
                    heap: HeapType::Extern,
                    ..
                },
                inputs,
            ) => Some(ScalarInitializer::WrappedInteger(init.pc(), inputs)),
            GlobalType::Immediate(_, inputs)
            | GlobalType::I32(inputs)
            | GlobalType::I64(inputs) => Some(ScalarInitializer::Integer(inputs)),
            GlobalType::Converted(_) => Some(ScalarInitializer::Converted(init.pc())),
            GlobalType::Mutable(_)
            | GlobalType::Immutable(_)
            | GlobalType::Typed(..)
            | GlobalType::Nullable(..)
            | GlobalType::Any(..)
            | GlobalType::Extern(..)
            | GlobalType::Eq(..)
            | GlobalType::Struct(..)
            | GlobalType::Array(..) => None,
        }
    }

    pub fn agrees(self, roots: &GlobalRoots) -> bool {
        let source = roots.inputs();
        match roots.prior {
            Operand::Immediate | Operand::WrappedImmediate => {
                matches!(self.ty, GlobalType::Immediate(_, inputs) if inputs == source)
            }
            Operand::Converted => matches!(self.ty, GlobalType::Converted(_)),
            Operand::Fresh(root) | Operand::Wrapped(root) => self.constructor() == Some(root),
            Operand::Other | Operand::Scalar(_) => {
                matches!(self.ty, GlobalType::Immutable(_))
                    || matches!(self.ty, GlobalType::I32(inputs) | GlobalType::I64(inputs) if inputs == source)
            }
        }
    }

    pub const fn constructor(self) -> Option<Constructor> {
        match self.ty {
            GlobalType::Mutable(_)
            | GlobalType::Immutable(_)
            | GlobalType::I32(_)
            | GlobalType::I64(_)
            | GlobalType::Immediate(..)
            | GlobalType::Converted(_) => None,
            GlobalType::Typed(_, root)
            | GlobalType::Nullable(_, root)
            | GlobalType::Any(_, root)
            | GlobalType::Extern(_, root)
            | GlobalType::Eq(_, root)
            | GlobalType::Struct(_, root)
            | GlobalType::Array(_, root) => Some(root),
        }
    }

    /// Root ordinal and the start of its constructor suffix. For an
    /// array this can include the immediately preceding scalar length.
    pub fn allocation(self) -> Result<Option<(AllocationOrdinal, usize)>, Error> {
        let Some(root) = self.constructor() else {
            return Ok(None);
        };
        let start = self.init().ok_or(Error::Capacity)?.pc();
        let pc = start
            .checked_add(size(root.offset)?)
            .ok_or(Error::Capacity)?;
        Ok(Some((root.root(), pc)))
    }

    pub const fn init(self) -> Option<GlobalInit> {
        self.origin.init()
    }

    pub fn check_import(self, slot: u32) -> Result<(), Error> {
        if self.origin != Declaration::imported(slot)? {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    pub fn expose(&mut self, export: usize) -> Result<(), Error> {
        self.export = Some(ExportOrdinal::new(export)?);
        Ok(())
    }

    /// A raw immutable import can be exported even without a local initializer.
    pub fn export(self) -> Option<usize> {
        self.export?.index()
    }
}

/// A source PC and an import ordinal both fit within the length of a byte
/// slice. Their high bit is free, even on a 32-bit host. Keep the independent
/// export ordinal and the original global storage charge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Declaration(NonZeroUsize);

impl Declaration {
    const IMPORT: usize = isize::MIN.unsigned_abs();

    fn imported(slot: u32) -> Result<Self, Error> {
        let slot = size(slot)?;
        if slot >= Self::IMPORT {
            return Err(Error::Capacity);
        }
        Ok(Self(
            NonZeroUsize::new(slot | Self::IMPORT).ok_or(Error::Capacity)?,
        ))
    }

    fn defined(pc: usize) -> Result<Self, Error> {
        if pc >= Self::IMPORT {
            return Err(Error::Capacity);
        }
        Ok(Self(GlobalInit::new(pc)?.0))
    }

    const fn init(self) -> Option<GlobalInit> {
        if self.0.get() >= Self::IMPORT {
            None
        } else {
            Some(GlobalInit(self.0))
        }
    }
}

const _: [(); size_of::<Declaration>()] = [(); size_of::<Option<GlobalInit>>()];

/// Converted reference payloads can be checked after reading the wrapper registry.
pub enum ScalarInitializer {
    Integer(IntegerInputs),
    WrappedInteger(usize, IntegerInputs),
    Converted(usize),
}

/// The image alone, specific globals, or the instance's full
/// immutable integer inputs determine the value of this expression.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IntegerInputs {
    Image,
    LeadingGlobal,
    SingleGlobal(u16),
    Consecutive(u16, NonZeroU8),
    Subset {
        first: u8,
        later: NonZeroU16,
    },
    #[default]
    Globals,
}

// Fresh results and their external wrappers have these supertypes. Sharing
// their discriminant with mutability leaves room for both the ordinal
// and the constructor location, even with 32-bit host pointers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GlobalType {
    Mutable(ValType),
    Immutable(ValType),
    I32(IntegerInputs),
    I64(IntegerInputs),
    Immediate(RefType, IntegerInputs),
    Converted(RefType),
    Typed(u32, Constructor),
    Nullable(u32, Constructor),
    Any(bool, Constructor),
    Extern(bool, Constructor),
    Eq(bool, Constructor),
    Struct(bool, Constructor),
    Array(bool, Constructor),
}

/// Initializers run in declaration order. Count every constructor even
/// when a later instruction or mutation replaces the resulting value.
#[derive(Default)]
pub struct GlobalRoots {
    allocated: u32,
    inputs: IntegerReads,
    sole: Option<u16>,
    prior: Operand,
}

impl GlobalRoots {
    // When the direct set does not fit, a single immutable input may
    // still fix every preceding definition read by this expression.
    const fn inputs(&self) -> IntegerInputs {
        let direct = self.inputs.source();
        if let IntegerInputs::Globals = direct
            && let Some(i) = self.sole
        {
            return IntegerInputs::SingleGlobal(i);
        }
        direct
    }

    pub fn instruction(
        &mut self,
        instr: &Instruction,
        globals: &[Global],
        start: usize,
        pc: usize,
    ) -> Result<(), Error> {
        let op = instr.op;
        if pc == start {
            self.inputs = IntegerReads::Image;
        }
        // Constant expressions can only read preceding immutable globals.
        // The validation walk checks this proof again in declaration order.
        if op == opcode::GLOBAL_GET {
            let Immediate::U32(i) = instr.arg else {
                return Err(Error::Malformed);
            };
            let ty = globals.get(size(i)?).map(|g| g.ty);
            if !matches!(
                ty,
                Some(GlobalType::I32(IntegerInputs::Image) | GlobalType::I64(IntegerInputs::Image))
            ) {
                let compact = u16::try_from(i).ok();
                let sole = if let Some(
                    GlobalType::I32(IntegerInputs::SingleGlobal(j))
                    | GlobalType::I64(IntegerInputs::SingleGlobal(j)),
                ) = ty
                {
                    Some(j)
                } else {
                    compact
                };
                if matches!(self.inputs, IntegerReads::Image) {
                    self.sole = sole;
                } else if self.sole != sole {
                    self.sole = None;
                }
                // Preserve small leading indices for subsequent definitions.
                self.inputs = self.inputs.read(i, pc == start && compact.is_none());
            }
        }
        let prior = core::mem::take(&mut self.prior);
        match op {
            opcode::REF_I31 => {
                self.prior = Operand::Immediate;
                return Ok(());
            }
            opcode::I32_CONST | opcode::GLOBAL_GET => {
                self.prior = Operand::Scalar(index(pc.checked_sub(start).ok_or(Error::Capacity)?)?);
                return Ok(());
            }
            // Inverse conversions preserve immediates and constructor
            // ordinals. Other valid inputs are null or a global read.
            opcode::EXTERN_CONVERT_ANY if pc != start => {
                self.prior = match prior {
                    Operand::Fresh(root) => Operand::Wrapped(root),
                    Operand::Immediate => Operand::WrappedImmediate,
                    Operand::Other
                    | Operand::Scalar(_)
                    | Operand::WrappedImmediate
                    | Operand::Converted
                    | Operand::Wrapped(_) => Operand::Converted,
                };
                return Ok(());
            }
            opcode::ANY_CONVERT_EXTERN if pc != start => {
                self.prior = match prior {
                    Operand::Wrapped(root) => Operand::Fresh(root),
                    Operand::WrappedImmediate => Operand::Immediate,
                    Operand::Other
                    | Operand::Scalar(_)
                    | Operand::Immediate
                    | Operand::Converted
                    | Operand::Fresh(_) => Operand::Converted,
                };
                return Ok(());
            }
            opcode::STRUCT_NEW
            | opcode::STRUCT_NEW_DEFAULT
            | opcode::ARRAY_NEW
            | opcode::ARRAY_NEW_DEFAULT
            | opcode::ARRAY_NEW_FIXED => {}
            _ => return Ok(()),
        };
        self.allocated = self.allocated.checked_add(1).ok_or(Error::Capacity)?;
        let ordinal = AllocationOrdinal(NonZeroU32::new(self.allocated).ok_or(Error::Capacity)?);
        let offset = index(pc.checked_sub(start).ok_or(Error::Capacity)?)?;
        // An arbitrary fill precedes the length. The validated suffix
        // still identifies a direct length without replaying that fill.
        let offset = if offset != 0
            && matches!(op, opcode::ARRAY_NEW | opcode::ARRAY_NEW_DEFAULT)
            && let Operand::Scalar(scalar) = prior
        {
            scalar
        } else {
            offset
        };
        let root = Constructor { ordinal, offset };
        self.prior = Operand::Fresh(root);
        Ok(())
    }
}

// A leading global has a full index only during validation. Restore
// recovers it from the admitted expression. Other indices must fit
// within the declaration charge or require ordinary replay.
#[derive(Clone, Copy, Default)]
enum IntegerReads {
    Image,
    Leading(u32),
    Single(u16),
    Consecutive(u16, NonZeroU8),
    Subset {
        first: u16,
        later: NonZeroU16,
    },
    #[default]
    Other,
}

impl IntegerReads {
    // The first slot is implicit. Each following bit names a distinct
    // global at a positive distance from it. Never truncate a dependency
    // when rebasing the set on a lower-numbered slot.
    fn read(self, i: u32, leading: bool) -> Self {
        let (first, later) = match self {
            Self::Image if leading => return Self::Leading(i),
            Self::Image => return u16::try_from(i).map_or(Self::Other, Self::Single),
            Self::Leading(first) => (first, 0),
            Self::Single(first) => (u32::from(first), 0),
            Self::Consecutive(first, more) => return Self::extend(first, more, i),
            Self::Subset { first, later } if later == NonZeroU16::MAX => {
                let Some(more) = Self::dense(later) else {
                    return Self::Other;
                };
                return Self::extend(first, more, i);
            }
            Self::Subset { first, later } => (u32::from(first), later.get()),
            Self::Other => return Self::Other,
        };
        if first == i {
            return self;
        }
        let Ok(base) = u16::try_from(first.min(i)) else {
            return Self::Other;
        };
        let distance = first.abs_diff(i);
        let Some(bit) = 1u16
            .checked_shl(distance.saturating_sub(1))
            .and_then(NonZeroU16::new)
        else {
            return Self::Other;
        };
        let bits = if i < first {
            let Some(expanded) = u32::from(later).checked_shl(distance) else {
                return Self::Other;
            };
            let Ok(bits) = u16::try_from(expanded) else {
                return Self::Other;
            };
            bits
        } else {
            later
        };
        Self::Subset {
            first: base,
            later: bit | bits,
        }
    }

    // A full mask describes a consecutive run. Extend only by neighbors,
    // so the length counts actual reads and cannot charge for a gap.
    fn extend(first: u16, more: NonZeroU8, i: u32) -> Self {
        let start = u32::from(first);
        let last = start.saturating_add(u32::from(more.get()));
        if (start..=last).contains(&i) {
            return Self::Consecutive(first, more);
        }
        if start.saturating_sub(i) > 1 || i.saturating_sub(last) > 1 {
            return Self::Other;
        }
        match (u16::try_from(start.min(i)), more.checked_add(1)) {
            (Ok(base), Some(next)) => Self::Consecutive(base, next),
            _ => Self::Other,
        }
    }

    const fn dense(later: NonZeroU16) -> Option<NonZeroU8> {
        // A nonzero mask contributes between one and sixteen reads.
        let n = later.get().count_ones();
        if n != later.get().trailing_ones() {
            return None;
        }
        let [count, ..] = n.to_le_bytes();
        NonZeroU8::new(count)
    }

    const fn source(self) -> IntegerInputs {
        match self {
            Self::Image => IntegerInputs::Image,
            Self::Leading(_) => IntegerInputs::LeadingGlobal,
            Self::Single(i) => IntegerInputs::SingleGlobal(i),
            Self::Consecutive(start, more) => IntegerInputs::Consecutive(start, more),
            // A later read can still lower the base into range. Narrow it
            // only after the declaration walk has seen every dependency.
            Self::Subset { first, later } => match first.to_le_bytes() {
                [first, 0] => IntegerInputs::Subset { first, later },
                // At a higher base a consecutive set still fits in three bytes.
                _ => match Self::dense(later) {
                    Some(more) => IntegerInputs::Consecutive(first, more),
                    None => IntegerInputs::Globals,
                },
            },
            Self::Other => IntegerInputs::Globals,
        }
    }
}

#[derive(Default)]
enum Operand {
    #[default]
    Other,
    Scalar(u32),
    Immediate,
    WrappedImmediate,
    Converted,
    Fresh(Constructor),
    Wrapped(Constructor),
}

/// The suffix determines the allocation's exact type, including its kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Constructor {
    ordinal: AllocationOrdinal,
    offset: u32,
}

impl Constructor {
    pub const fn root(self) -> AllocationOrdinal {
        self.ordinal
    }
}

/// One-based allocation order, independent of element and type indices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AllocationOrdinal(NonZeroU32);

impl AllocationOrdinal {
    pub fn index(self) -> Result<usize, Error> {
        size(self.0.get().checked_sub(1).ok_or(Error::Capacity)?)
    }
}

const _: [(); size_of::<Global>()] = [(); size_of::<(ValType, Option<usize>, bool)>()];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GlobalInit(NonZeroUsize);

impl GlobalInit {
    fn new(pc: usize) -> Result<Self, Error> {
        Ok(Self(NonZeroUsize::new(pc).ok_or(Error::Capacity)?))
    }

    pub const fn pc(self) -> usize {
        self.0.get()
    }
}

/// The export vector has at most `u32::MAX` entries. Its one-based
/// ordinal leaves a niche for a declaration without an export.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExportOrdinal(NonZeroU32);

impl ExportOrdinal {
    fn new(export: usize) -> Result<Self, Error> {
        Ok(Self(
            NonZeroU32::MIN
                .checked_add(index(export)?)
                .ok_or(Error::Capacity)?,
        ))
    }

    fn index(self) -> Option<usize> {
        size(self.0.get().checked_sub(1)?).ok()
    }
}

const _: [(); size_of::<(Option<GlobalInit>, Option<ExportOrdinal>)>()] =
    [(); size_of::<Option<usize>>()];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Func {
    ty: u32,
    slot: usize,
    body: Option<(NonZeroUsize, Span)>,
    declared: bool,
}

impl Func {
    pub const fn new(slot: usize, ty: u32) -> Self {
        Self {
            ty,
            slot,
            body: None,
            declared: false,
        }
    }

    // Function signatures and bodies come from separate sections.
    // Check the actual host row before joining them or marking a reference.
    pub const fn check_slot(&self, slot: usize) -> Result<(), Error> {
        if slot != self.slot {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    pub fn declare(&mut self, slot: usize) -> Result<(), Error> {
        self.check_slot(slot)?;
        self.declared = true;
        Ok(())
    }

    pub const fn ty(&self) -> u32 {
        self.ty
    }

    pub const fn declared(&self) -> bool {
        self.declared
    }

    pub fn define(&mut self, slot: usize, pc: usize, locals: Span) -> Result<(), Error> {
        self.check_slot(slot)?;
        if self.body.is_some() {
            return Err(Error::Capacity);
        }
        // The binary header always precedes code. Use the zero niche
        // to keep the slot within the original charged size.
        let pc = NonZeroUsize::new(pc).ok_or(Error::Capacity)?;
        self.body = Some((pc, locals));
        Ok(())
    }

    pub fn body(&self) -> Option<(usize, Span)> {
        self.body.map(|(pc, locals)| (pc.get(), locals))
    }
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
    Active(SegmentTarget),
}

// Preserve the charged size of the old mode, index and offset.
const _: [(); size_of::<Mode>()] = [(); size_of::<(u32, u32, usize)>()];

/// Keep the offset dependency with the target whose expression was walked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SegmentTarget {
    index: u32,
    offset: usize,
    inputs: IntegerInputs,
}

impl SegmentTarget {
    pub const fn new(index: u32, offset: usize, roots: &GlobalRoots) -> Self {
        Self {
            index,
            offset,
            inputs: roots.inputs(),
        }
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn offset(self) -> usize {
        self.offset
    }

    pub const fn inputs(self) -> IntegerInputs {
        self.inputs
    }

    pub fn agrees(self, roots: &GlobalRoots) -> bool {
        self == Self::new(self.index, self.offset, roots)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element {
    pub ty: RefType,
    mode: ElementMode,
    pub items: Span,
}

impl Element {
    pub const fn new(ty: RefType, mode: Mode, flags_pc: usize, items: Span) -> Self {
        let mode = match mode {
            Mode::Passive => ElementMode::Passive(flags_pc),
            Mode::Declarative => ElementMode::Declarative(flags_pc),
            Mode::Active(target) => ElementMode::Active(target),
        };
        Self { ty, mode, items }
    }

    pub const fn mode(&self) -> Mode {
        match self.mode {
            ElementMode::Passive(_) => Mode::Passive,
            ElementMode::Declarative(_) => Mode::Declarative,
            ElementMode::Active(target) => Mode::Active(target),
        }
    }

    pub const fn offset(&self) -> usize {
        match self.mode {
            ElementMode::Passive(pc) | ElementMode::Declarative(pc) => pc,
            ElementMode::Active(target) => target.offset(),
        }
    }
}

// An empty segment still has a type. Identify it by its flags if there
// is no target expression. Either position precedes all its items.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ElementMode {
    Passive(usize),
    Declarative(usize),
    Active(SegmentTarget),
}

const _: [(); size_of::<Mode>()] = [(); size_of::<ElementMode>()];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Init {
    offset: usize,
    source: ElementSource,
}

impl Init {
    // A constructor needs its full suffix. Otherwise use the same
    // field for the projection that must agree with the saved payload.
    const IMMEDIATE: NonZeroU32 = NonZeroU32::MIN.saturating_add(1);
    const WRAPPED_IMMEDIATE: NonZeroU32 = Self::IMMEDIATE.saturating_add(1);
    const CONVERTED: NonZeroU32 = Self::WRAPPED_IMMEDIATE.saturating_add(1);

    const IMAGE_IMMEDIATE: NonZeroU32 = Self::CONVERTED.saturating_add(1);
    const IMAGE_WRAPPER: NonZeroU32 = Self::IMAGE_IMMEDIATE.saturating_add(1);

    const LEADING_IMMEDIATE: NonZeroU32 = Self::IMAGE_WRAPPER.saturating_add(1);
    const LEADING_WRAPPER: NonZeroU32 = Self::LEADING_IMMEDIATE.saturating_add(1);

    // Without an allocation ordinal the upper half of the suffix
    // holds an index or a set. The second byte holds a base or a run length.
    const SINGLE_IMMEDIATE: NonZeroU32 = Self::LEADING_WRAPPER.saturating_add(1);
    const SINGLE_WRAPPER: NonZeroU32 = Self::SINGLE_IMMEDIATE.saturating_add(1);
    const SUBSET_IMMEDIATE: NonZeroU32 = Self::SINGLE_WRAPPER.saturating_add(1);
    const SUBSET_WRAPPER: NonZeroU32 = Self::SUBSET_IMMEDIATE.saturating_add(1);

    const RUN_IMMEDIATE: NonZeroU32 = Self::SUBSET_WRAPPER.saturating_add(1);

    const RUN_WRAPPER: NonZeroU32 = Self::RUN_IMMEDIATE.saturating_add(1);

    pub const fn function(offset: usize, index: u32) -> Self {
        Self {
            offset,
            source: ElementSource::Func(index),
        }
    }

    /// Tables precede globals in the binary, but allocation visits globals,
    /// tables, then elements. Each constructor occupies at least three bytes
    /// within one of three sections of at most `u32::MAX` bytes each.
    pub fn expression(
        offset: usize,
        globals: &GlobalRoots,
        tables: &GlobalRoots,
        elements: &GlobalRoots,
    ) -> Result<Self, Error> {
        let source = elements.inputs();
        let (root, suffix) = match elements.prior {
            Operand::Immediate => (
                None,
                match source {
                    IntegerInputs::Image => Self::IMAGE_IMMEDIATE,
                    IntegerInputs::LeadingGlobal => Self::LEADING_IMMEDIATE,
                    IntegerInputs::SingleGlobal(i) => {
                        Self::SINGLE_IMMEDIATE | (u32::from(i) << u16::BITS)
                    }
                    IntegerInputs::Consecutive(start, more) => {
                        Self::RUN_IMMEDIATE
                            | (u32::from(more.get()) << u8::BITS)
                            | (u32::from(start) << u16::BITS)
                    }
                    IntegerInputs::Subset { first, later } => {
                        Self::SUBSET_IMMEDIATE
                            | (u32::from(first) << u8::BITS)
                            | (u32::from(later.get()) << u16::BITS)
                    }
                    IntegerInputs::Globals => Self::IMMEDIATE,
                },
            ),
            Operand::WrappedImmediate => (
                None,
                match source {
                    IntegerInputs::Image => Self::IMAGE_WRAPPER,
                    IntegerInputs::LeadingGlobal => Self::LEADING_WRAPPER,
                    IntegerInputs::SingleGlobal(i) => {
                        Self::SINGLE_WRAPPER | (u32::from(i) << u16::BITS)
                    }
                    IntegerInputs::Consecutive(start, more) => {
                        Self::RUN_WRAPPER
                            | (u32::from(more.get()) << u8::BITS)
                            | (u32::from(start) << u16::BITS)
                    }
                    IntegerInputs::Subset { first, later } => {
                        Self::SUBSET_WRAPPER
                            | (u32::from(first) << u8::BITS)
                            | (u32::from(later.get()) << u16::BITS)
                    }
                    IntegerInputs::Globals => Self::WRAPPED_IMMEDIATE,
                },
            ),
            Operand::Converted => (None, Self::CONVERTED),
            Operand::Other | Operand::Scalar(_) => (None, NonZeroU32::MIN),
            Operand::Fresh(terminal) | Operand::Wrapped(terminal) => {
                let ordinal = terminal
                    .ordinal
                    .0
                    .checked_add(globals.allocated)
                    .and_then(|n| n.checked_add(tables.allocated))
                    .ok_or(Error::Capacity)?;
                let suffix = NonZeroU32::MIN
                    .checked_add(terminal.offset)
                    .ok_or(Error::Capacity)?;
                (Some(AllocationOrdinal(ordinal)), suffix)
            }
        };
        Ok(Self {
            offset,
            source: ElementSource::Expr { root, suffix },
        })
    }

    pub const fn scalar_initializer(self) -> Option<ScalarInitializer> {
        let ElementSource::Expr { root: None, suffix } = self.source else {
            return None;
        };
        match suffix {
            Self::IMAGE_IMMEDIATE => Some(ScalarInitializer::Integer(IntegerInputs::Image)),
            Self::IMAGE_WRAPPER => Some(ScalarInitializer::WrappedInteger(
                self.offset,
                IntegerInputs::Image,
            )),
            Self::LEADING_IMMEDIATE => {
                Some(ScalarInitializer::Integer(IntegerInputs::LeadingGlobal))
            }
            Self::LEADING_WRAPPER => Some(ScalarInitializer::WrappedInteger(
                self.offset,
                IntegerInputs::LeadingGlobal,
            )),
            Self::IMMEDIATE => Some(ScalarInitializer::Integer(IntegerInputs::Globals)),
            Self::WRAPPED_IMMEDIATE => Some(ScalarInitializer::WrappedInteger(
                self.offset,
                IntegerInputs::Globals,
            )),
            Self::CONVERTED => Some(ScalarInitializer::Converted(self.offset)),
            _ => {
                let [a, first, lo, hi] = suffix.get().to_le_bytes();
                let tag = NonZeroU32::new(u32::from_le_bytes([a, 0, 0, 0]));
                let payload = u16::from_le_bytes([lo, hi]);
                let source = match tag {
                    Some(Self::SUBSET_IMMEDIATE | Self::SUBSET_WRAPPER) => {
                        let Some(bits) = NonZeroU16::new(payload) else {
                            return None;
                        };
                        IntegerInputs::Subset { first, later: bits }
                    }
                    Some(Self::RUN_IMMEDIATE | Self::RUN_WRAPPER) => {
                        let Some(more) = NonZeroU8::new(first) else {
                            return None;
                        };
                        IntegerInputs::Consecutive(payload, more)
                    }
                    _ => IntegerInputs::SingleGlobal(payload),
                };
                match tag {
                    Some(Self::SINGLE_IMMEDIATE | Self::SUBSET_IMMEDIATE | Self::RUN_IMMEDIATE) => {
                        Some(ScalarInitializer::Integer(source))
                    }
                    Some(Self::SINGLE_WRAPPER | Self::SUBSET_WRAPPER | Self::RUN_WRAPPER) => {
                        Some(ScalarInitializer::WrappedInteger(self.offset, source))
                    }
                    _ => None,
                }
            }
        }
    }

    pub const fn offset(self) -> usize {
        self.offset
    }

    pub const fn function_index(self) -> Option<u32> {
        match self.source {
            ElementSource::Func(index) => Some(index),
            ElementSource::Expr { .. } => None,
        }
    }

    pub const fn root(self) -> Option<AllocationOrdinal> {
        match self.source {
            ElementSource::Expr { root, .. } => root,
            ElementSource::Func(_) => None,
        }
    }

    pub fn allocation(self) -> Result<Option<usize>, Error> {
        let ElementSource::Expr {
            root: Some(_),
            suffix,
        } = self.source
        else {
            return Ok(None);
        };
        let delta = suffix.get().checked_sub(1).ok_or(Error::Capacity)?;
        Ok(Some(
            self.offset
                .checked_add(size(delta)?)
                .ok_or(Error::Capacity)?,
        ))
    }
}

/// A one-based suffix leaves a niche for a function index. Validation
/// reconstructs the complete expression, including its allocation ordinal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ElementSource {
    Func(u32),
    Expr {
        root: Option<AllocationOrdinal>,
        suffix: NonZeroU32,
    },
}

const _: [(); size_of::<Init>()] = [(); size_of::<(usize, u32, u32)>()];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Data {
    pub mode: Mode,
    pub bytes: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Control {
    // Until closing, link is a parent index and pending identifies this
    // row. Branch PCs follow the module header, so the stamp fits beside
    // the optional alternative without increasing the retained charge.
    pending: Option<NonZeroUsize>,
    link: usize,
    alternate: Option<NonZeroUsize>,
}

impl Control {
    pub const VACANT: Self = Self {
        pending: None,
        link: usize::MAX,
        alternate: None,
    };

    pub fn open(slot: usize, parent: usize) -> Result<Self, Error> {
        Ok(Self {
            pending: Some(NonZeroUsize::new(!slot).ok_or(Error::Capacity)?),
            link: parent,
            alternate: None,
        })
    }

    /// A later host loan can restore opener order after a misplaced edit.
    /// Check the slot on the exclusive borrow used for the patch itself.
    pub fn edit(&mut self, slot: usize) -> Result<PendingControl<'_>, Error> {
        if self.pending.map(|row| !row.get()) != Some(slot) {
            return Err(Error::Capacity);
        }
        Ok(PendingControl(self))
    }

    pub fn targets(self) -> Result<BranchTargets, Error> {
        if self.pending.is_some() || self.link == usize::MAX {
            return Err(Error::Capacity);
        }
        Ok(BranchTargets {
            end: self.link,
            otherwise: self.alternate.map(NonZeroUsize::get),
        })
    }
}

pub struct PendingControl<'a>(&'a mut Control);

impl PendingControl<'_> {
    pub fn alternate(&mut self, pc: usize) -> Result<(), Error> {
        if self.0.alternate.is_some() {
            return Err(Error::Malformed);
        }
        self.0.alternate = Some(NonZeroUsize::new(pc).ok_or(Error::Capacity)?);
        Ok(())
    }

    pub const fn close(self, pc: usize) -> usize {
        self.0.pending = None;
        core::mem::replace(&mut self.0.link, pc)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BranchTargets {
    pub end: usize,
    pub otherwise: Option<usize>,
}

const _: [(); size_of::<BranchTargets>()] = [(); size_of::<Control>()];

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
