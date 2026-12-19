//! Bounded readers for the scalar encodings and instruction operands of Core 3.0.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_types::{
    Block, Catch, EMPTY_BLOCK_TYPE, Error, Field, HeapType, Immediate, Instruction, MemArg,
    MemoryBounds, Packed, RefType, Span, TableBounds, ValType,
    opcode::{self as op, Operand},
    size,
};

macro_rules! leb {
    ($($ty:ty),+) => {
        $(impl Leb for $ty {
            const BITS: u32 = <$ty>::BITS;
            const SIGNED: bool = <$ty>::MIN != 0;
        })+
    };
}

const MAXIMUM: u8 = 1;
const SHARED: u8 = 1 << 1;
const WIDE: u8 = 1 << 2;
const LEB_MORE: u8 = 0x80;
const LEB_SIGN: u8 = 0x40;
const LEB_PAYLOAD: u8 = 0x7f;
const LEB_BITS: u32 = LEB_PAYLOAD.count_ones();

// Core binary format: value types, packed storage and reference types.
const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
const F32: u8 = 0x7d;
const F64: u8 = 0x7c;
const V128: u8 = 0x7b;
const I8: u8 = 0x78;
const I16: u8 = 0x77;
const REF_NULL: u8 = 0x63;
const REF: u8 = 0x64;
const NO_EXN: u8 = 0x74;
const NO_FUNC: u8 = 0x73;
const NO_EXTERN: u8 = 0x72;
const NONE: u8 = 0x71;
const FUNC: u8 = 0x70;
const EXTERN: u8 = 0x6f;
const ANY: u8 = 0x6e;
const EQ: u8 = 0x6d;
const I31: u8 = 0x6c;
const STRUCT: u8 = 0x6b;
const ARRAY: u8 = 0x6a;
const EXN: u8 = 0x69;

/// Section readers share absolute program counters but cannot overrun a section.
pub struct Reader<'a> {
    remaining: &'a [u8],
    end: usize,
}

impl<'a> Reader<'a> {
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self {
            remaining: bytes,
            end: bytes.len(),
        }
    }

    pub fn at(bytes: &'a [u8], pc: usize) -> Result<Self, Error> {
        let remaining = bytes.get(pc..).ok_or(Error::Malformed)?;
        Ok(Self {
            remaining,
            end: bytes.len(),
        })
    }

    pub const fn position(&self) -> usize {
        // Only a suffix of the original region remains.
        self.end.saturating_sub(self.remaining.len())
    }

    pub const fn remaining(&self) -> &'a [u8] {
        self.remaining
    }

    pub const fn done(&self) -> bool {
        self.remaining.is_empty()
    }

    pub fn peek(&self) -> Result<u8, Error> {
        self.remaining.first().copied().ok_or(Error::Malformed)
    }

    pub fn byte(&mut self) -> Result<u8, Error> {
        let (&byte, tail) = self.remaining.split_first().ok_or(Error::Malformed)?;
        self.remaining = tail;
        Ok(byte)
    }

    fn split(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let (bytes, tail) = self
            .remaining
            .split_at_checked(len)
            .ok_or(Error::Malformed)?;
        self.remaining = tail;
        Ok(bytes)
    }

    pub fn take(&mut self, len: usize) -> Result<Span, Error> {
        let start = self.position();
        self.split(len)?;
        Ok(Span { start, len })
    }

    pub fn section(&mut self) -> Result<Self, Error> {
        let remaining = self.byte_string()?;
        Ok(Self {
            remaining,
            end: self.position(),
        })
    }

    pub fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (bytes, tail) = self.remaining.split_first_chunk().ok_or(Error::Malformed)?;
        self.remaining = tail;
        Ok(*bytes)
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        self.leb()
    }
    fn u64(&mut self) -> Result<u64, Error> {
        self.leb()
    }
    fn leb<T>(&mut self) -> Result<T, Error>
    where
        T: Leb,
    {
        // The wide accumulator preserves all padding bits in the last group.
        // One destination type selects the width, sign extension and final range.
        let mut bits = 0;
        let mut shift = 0u32;
        for _ in 0..T::BITS.div_ceil(LEB_BITS) {
            let b = self.byte()?;
            bits |= i128::from(b & LEB_PAYLOAD)
                .checked_shl(shift)
                .ok_or(Error::Malformed)?;
            shift = shift.checked_add(LEB_BITS).ok_or(Error::Malformed)?;
            if b & LEB_MORE == 0 {
                if T::SIGNED && b & LEB_SIGN != 0 {
                    bits |= (-1i128).checked_shl(shift).ok_or(Error::Malformed)?;
                }
                return T::try_from(bits).map_err(|_| Error::Malformed);
            }
        }
        Err(Error::Malformed)
    }
    /// Each vector item consumes at least one byte. Reject impossible counts
    /// before walking the vector or requesting scratch storage.
    pub fn length(&mut self) -> Result<usize, Error> {
        let count = size(self.u32()?)?;
        if count > self.remaining.len() {
            return Err(Error::Malformed);
        }
        Ok(count)
    }
    pub fn byte_string(&mut self) -> Result<&'a [u8], Error> {
        let len = self.length()?;
        self.split(len)
    }
    pub fn string(&mut self) -> Result<Span, Error> {
        let n = self.length()?;
        self.take(n)
    }
    pub fn name(&mut self) -> Result<Span, Error> {
        let len = self.length()?;
        let start = self.position();
        core::str::from_utf8(self.split(len)?).map_err(|_| Error::Malformed)?;
        Ok(Span { start, len })
    }
    pub fn flag(&mut self) -> Result<bool, Error> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }
    pub fn memory_bounds(&mut self) -> Result<MemoryBounds, Error> {
        let flags = self.byte()?;
        if flags & SHARED != 0 {
            if flags != (MAXIMUM | SHARED) && flags != (MAXIMUM | SHARED | WIDE) {
                return Err(Error::Malformed);
            }
            return MemoryBounds::new_shared(flags & WIDE != 0, self.u64()?, self.u64()?);
        }
        let (min, max) = self.limits(flags)?;
        MemoryBounds::new(flags & WIDE != 0, min, max)
    }
    pub fn table_bounds(&mut self) -> Result<TableBounds, Error> {
        let flags = self.byte()?;
        let (min, max) = self.limits(flags)?;
        TableBounds::new(flags & WIDE != 0, min, max)
    }
    fn limits(&mut self, flags: u8) -> Result<(u64, Option<u64>), Error> {
        if flags & !(MAXIMUM | WIDE) != 0 {
            return Err(Error::Malformed);
        }
        let min = self.u64()?;
        let max = if flags & MAXIMUM != 0 {
            Some(self.u64()?)
        } else {
            None
        };
        Ok((min, max))
    }
    pub fn valtype(&mut self) -> Result<ValType, Error> {
        let ty = match self.peek()? {
            I32 => ValType::I32,
            I64 => ValType::I64,
            F32 => ValType::F32,
            F64 => ValType::F64,
            V128 => ValType::V128,
            _ => return self.reftype().map(ValType::Ref),
        };
        self.byte()?;
        Ok(ty)
    }
    pub fn field(&mut self) -> Result<Field, Error> {
        let ty = match self.peek()? {
            I8 => {
                self.byte()?;
                Packed::I8
            }
            I16 => {
                self.byte()?;
                Packed::I16
            }
            _ => Packed::Value(self.valtype()?),
        };
        Ok(Field {
            ty,
            mutable: self.flag()?,
        })
    }
    pub fn reftype(&mut self) -> Result<RefType, Error> {
        let nullable = match self.peek()? {
            REF_NULL | REF => self.byte()? == REF_NULL,
            EXN..=NO_EXN => true,
            _ => return Err(Error::Malformed),
        };
        Ok(RefType {
            nullable,
            heap: self.heap()?,
        })
    }
    fn heap(&mut self) -> Result<HeapType, Error> {
        let ty = match self.peek()? {
            NO_EXN => HeapType::NoExn,
            NO_FUNC => HeapType::NoFunc,
            NO_EXTERN => HeapType::NoExtern,
            NONE => HeapType::None,
            FUNC => HeapType::Func,
            EXTERN => HeapType::Extern,
            ANY => HeapType::Any,
            EQ => HeapType::Eq,
            I31 => HeapType::I31,
            STRUCT => HeapType::Struct,
            ARRAY => HeapType::Array,
            EXN => HeapType::Exn,
            _ => return self.leb().map(|TypeIndex(index)| HeapType::Type(index)),
        };
        self.byte()?;
        Ok(ty)
    }
    pub fn block(&mut self) -> Result<Block, Error> {
        match self.peek()? {
            EMPTY_BLOCK_TYPE => {
                self.byte()?;
                Ok(Block::Empty)
            }
            byte if byte > EMPTY_BLOCK_TYPE && byte <= LEB_PAYLOAD => {
                self.valtype().map(Block::Value)
            }
            _ => self.leb().map(|TypeIndex(index)| Block::Type(index)),
        }
    }
    pub fn catch(&mut self) -> Result<Catch, Error> {
        const WITH_REFERENCE: u8 = 1;
        const CATCH_ALL: u8 = 1 << 1;
        let flags = self.byte()?;
        if flags & !(WITH_REFERENCE | CATCH_ALL) != 0 {
            return Err(Error::Malformed);
        }
        let tag = if flags & CATCH_ALL == 0 {
            Some(self.u32()?)
        } else {
            None
        };
        Ok(Catch {
            tag,
            target: self.u32()?,
            reference: flags & WITH_REFERENCE != 0,
        })
    }
    fn memarg(&mut self, op: op::Opcode) -> Result<MemoryEncoding, Error> {
        const ALIGNMENT: u32 = 0x3f;
        const EXPLICIT_MEMORY: u32 = 1 << 6;
        let flags = self.u32()?;
        if flags & !(ALIGNMENT | EXPLICIT_MEMORY) != 0 {
            return Err(Error::Malformed);
        }
        let memory = if flags & EXPLICIT_MEMORY != 0 {
            self.u32()?
        } else {
            0
        };
        let offset = self.u64()?;
        let address = MemArg { memory, offset };
        let align = flags & ALIGNMENT;
        let lane = if matches!(op.operand(), Operand::MemoryLane) {
            Some(self.byte()?)
        } else {
            None
        };
        Ok(MemoryEncoding {
            op,
            address,
            align,
            lane,
        })
    }

    /// Scan syntax for section indexing. Memory operations cannot affect
    /// expression structure. Their alignment and lane are static semantics:
    /// checking them here could hide a later malformed byte or missing end.
    pub fn scan(&mut self) -> Result<Scanned, Error> {
        let op = self.opcode()?;
        if matches!(op.operand(), Operand::Memory | Operand::MemoryLane) {
            self.memarg(op)?;
            return Ok(Scanned::Memory);
        }
        self.operands(op).map(Scanned::Other)
    }

    pub fn instruction(&mut self) -> Result<Instruction, Error> {
        let op = self.opcode()?;
        self.operands(op)
    }

    fn opcode(&mut self) -> Result<op::Opcode, Error> {
        let byte = self.byte()?;
        if op::is_prefix(byte) {
            op::prefixed(byte, self.u32()?)
        } else {
            op::single(byte)
        }
        .ok_or(Error::Malformed)
    }

    fn operands(&mut self, op: op::Opcode) -> Result<Instruction, Error> {
        let arg = match op.operand() {
            Operand::None => Immediate::None,
            Operand::Block => Immediate::Block(self.block()?),
            Operand::Index => Immediate::U32(self.u32()?),
            Operand::Pair => Immediate::Pair(self.u32()?, self.u32()?),
            Operand::Branches => {
                let count = self.u32()?.checked_add(1).ok_or(Error::Malformed)?;
                let start = self.position();
                for _ in 0..count {
                    self.u32()?;
                }
                Immediate::List { start, count }
            }
            Operand::Types => {
                let count = self.u32()?;
                let start = self.position();
                for _ in 0..count {
                    self.valtype()?;
                }
                Immediate::List { start, count }
            }
            Operand::TryTable => {
                let bt = self.block()?;
                let count = self.u32()?;
                let start = self.position();
                for _ in 0..count {
                    self.catch()?;
                }
                Immediate::Try(bt, start, count)
            }
            Operand::Memory | Operand::MemoryLane => self.memarg(op)?.decode()?,
            Operand::Fence => {
                const RESERVED: u8 = 0;
                if self.byte()? != RESERVED {
                    return Err(Error::Malformed);
                }
                Immediate::None
            }
            Operand::I32 => Immediate::I32(self.leb()?),
            Operand::I64 => Immediate::I64(self.leb()?),
            Operand::F32 => Immediate::F32(u32::from_le_bytes(self.fixed()?)),
            Operand::F64 => Immediate::F64(u64::from_le_bytes(self.fixed()?)),
            Operand::Heap => Immediate::Heap(self.heap()?),
            Operand::Cast => {
                const FROM_NULLABLE: u8 = 1;
                const TO_NULLABLE: u8 = 1 << 1;
                let flags = self.byte()?;
                if flags & !(FROM_NULLABLE | TO_NULLABLE) != 0 {
                    return Err(Error::Malformed);
                }
                Immediate::Cast {
                    target: self.u32()?,
                    from: RefType {
                        nullable: flags & FROM_NULLABLE != 0,
                        heap: self.heap()?,
                    },
                    to: RefType {
                        nullable: flags & TO_NULLABLE != 0,
                        heap: self.heap()?,
                    },
                }
            }
            Operand::V128 => Immediate::V128(self.fixed()?),
            Operand::Lane(_) => Immediate::U32(u32::from(self.byte()?)),
        };
        Ok(Instruction {
            op,
            arg,
            next: self.position(),
        })
    }
}

/// Section indexing needs no semantic memory descriptor.
pub enum Scanned {
    Memory,
    Other(Instruction),
}

struct MemoryEncoding {
    op: op::Opcode,
    address: MemArg,
    align: u32,
    lane: Option<u8>,
}

impl MemoryEncoding {
    fn decode(self) -> Result<Immediate, Error> {
        let Self {
            op,
            address,
            align,
            lane,
        } = self;
        if op == op::MEMORY_ATOMIC_NOTIFY {
            if align != willclimb_types::NOTIFY_WIDTH.align().exponent() {
                return Err(Error::Invalid);
            }
            return Ok(Immediate::Notify(address));
        }
        Ok(Immediate::Mem(
            address,
            willclimb_types::Access::decode(op, align, lane)?,
        ))
    }
}

trait Leb: TryFrom<i128> {
    const BITS: u32;
    const SIGNED: bool;
}

leb!(u32, u64, i32, i64);

/// The binary spelling uses s33, but negative indices are never valid.
struct TypeIndex(u32);

impl Leb for TypeIndex {
    const BITS: u32 = 33;
    const SIGNED: bool = true;
}

impl TryFrom<i128> for TypeIndex {
    type Error = core::num::TryFromIntError;

    fn try_from(bits: i128) -> Result<Self, Self::Error> {
        u32::try_from(bits).map(Self)
    }
}

pub fn decode(bytes: &[u8], pc: usize) -> Result<Instruction, Error> {
    Reader::at(bytes, pc)?.instruction()
}
