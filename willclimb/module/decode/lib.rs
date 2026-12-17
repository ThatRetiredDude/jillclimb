//! Bounded readers for the scalar encodings and instruction operands of Core 3.0.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_types::{
    Block, Bounds, Catch, EMPTY_BLOCK_TYPE, Error, Field, HeapType, Immediate, Instruction, MemArg,
    Packed, RefType, Span, ValType,
    opcode::{self as op, Operand},
    size,
};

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
    pub bytes: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub const fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    pub const fn done(&self) -> bool {
        self.pos == self.bytes.len()
    }
    pub fn peek(&self) -> Result<u8, Error> {
        self.bytes.get(self.pos).copied().ok_or(Error::Malformed)
    }
    pub fn byte(&mut self) -> Result<u8, Error> {
        let b = self.peek()?;
        self.pos = self.pos.checked_add(1).ok_or(Error::Malformed)?;
        Ok(b)
    }
    pub fn take(&mut self, len: usize) -> Result<Span, Error> {
        let start = self.pos;
        self.pos = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(Error::Malformed)?;
        Ok(Span { start, len })
    }
    pub fn section(&mut self) -> Result<Self, Error> {
        let len = self.length()?;
        let span = self.take(len)?;
        Ok(Self::new(
            self.bytes.get(..self.pos).ok_or(Error::Malformed)?,
            span.start,
        ))
    }
    pub fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?
            .slice(self.bytes)?
            .try_into()
            .map_err(|_| Error::Malformed)
    }
    pub fn u32(&mut self) -> Result<u32, Error> {
        u32::try_from(self.leb(Leb::U32)?).map_err(|_| Error::Malformed)
    }
    fn u64(&mut self) -> Result<u64, Error> {
        u64::try_from(self.leb(Leb::U64)?).map_err(|_| Error::Malformed)
    }
    fn typeidx(&mut self) -> Result<u32, Error> {
        // A type index in a block or heap type is a non-negative signed s33.
        u32::try_from(self.leb(Leb::S33)?).map_err(|_| Error::Malformed)
    }
    fn leb(&mut self, encoding: Leb) -> Result<i128, Error> {
        // The wide accumulator preserves all padding bits in the last group.
        // The caller checks the decoded range, including sign extension.
        let mut bits = 0;
        let mut shift = 0u32;
        for _ in 0..encoding.bits().div_ceil(LEB_BITS) {
            let b = self.byte()?;
            bits |= i128::from(b & LEB_PAYLOAD)
                .checked_shl(shift)
                .ok_or(Error::Malformed)?;
            shift = shift.checked_add(LEB_BITS).ok_or(Error::Malformed)?;
            if b & LEB_MORE == 0 {
                if encoding.signed() && b & LEB_SIGN != 0 {
                    bits |= (-1i128).checked_shl(shift).ok_or(Error::Malformed)?;
                }
                return Ok(bits);
            }
        }
        Err(Error::Malformed)
    }
    /// Each vector item consumes at least one byte. Reject impossible counts
    /// before walking the vector or requesting scratch storage.
    pub fn length(&mut self) -> Result<usize, Error> {
        let count = size(self.u32()?)?;
        if count > self.bytes.len().saturating_sub(self.pos) {
            return Err(Error::Malformed);
        }
        Ok(count)
    }
    pub fn string(&mut self) -> Result<Span, Error> {
        let n = self.length()?;
        self.take(n)
    }
    pub fn name(&mut self) -> Result<Span, Error> {
        let span = self.string()?;
        core::str::from_utf8(span.slice(self.bytes)?).map_err(|_| Error::Malformed)?;
        Ok(span)
    }
    pub fn flag(&mut self) -> Result<bool, Error> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }
    pub fn bounds(&mut self) -> Result<Bounds, Error> {
        const MAXIMUM: u8 = 1;
        const SHARED: u8 = 1 << 1;
        const WIDE: u8 = 1 << 2;
        let flags = self.byte()?;
        if flags & !(MAXIMUM | SHARED | WIDE) != 0 || flags & (MAXIMUM | SHARED) == SHARED {
            return Err(Error::Malformed);
        }
        let min = self.u64()?;
        let max = if flags & MAXIMUM != 0 {
            Some(self.u64()?)
        } else {
            None
        };
        Ok(Bounds {
            shared: flags & SHARED != 0,
            wide: flags & WIDE != 0,
            min,
            max,
        })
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
            _ => return self.typeidx().map(HeapType::Type),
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
            _ => self.typeidx().map(Block::Type),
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
    fn memarg(&mut self) -> Result<MemArg, Error> {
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
        Ok(MemArg {
            memory,
            align: flags & ALIGNMENT,
            offset,
            lane: 0,
        })
    }
    pub fn instruction(&mut self) -> Result<Instruction, Error> {
        let byte = self.byte()?;
        let op = if op::is_prefix(byte) {
            op::prefixed(byte, self.u32()?)
        } else {
            op::single(byte)
        }
        .ok_or(Error::Malformed)?;
        let arg = match op.operand() {
            Operand::None => Immediate::None,
            Operand::Block => Immediate::Block(self.block()?),
            Operand::Index => Immediate::U32(self.u32()?),
            Operand::Pair => Immediate::Pair(self.u32()?, self.u32()?),
            Operand::Branches => {
                let count = self.u32()?.checked_add(1).ok_or(Error::Malformed)?;
                let start = self.pos;
                for _ in 0..count {
                    self.u32()?;
                }
                Immediate::List { start, count }
            }
            Operand::Types => {
                let count = self.u32()?;
                let start = self.pos;
                for _ in 0..count {
                    self.valtype()?;
                }
                Immediate::List { start, count }
            }
            Operand::TryTable => {
                let bt = self.block()?;
                let count = self.u32()?;
                let start = self.pos;
                for _ in 0..count {
                    self.catch()?;
                }
                Immediate::Try(bt, start, count)
            }
            Operand::Memory => Immediate::Mem(self.memarg()?),
            Operand::MemoryLane => {
                let mut arg = self.memarg()?;
                arg.lane = self.byte()?;
                Immediate::Mem(arg)
            }
            Operand::Fence => {
                const RESERVED: u8 = 0;
                if self.byte()? != RESERVED {
                    return Err(Error::Malformed);
                }
                Immediate::None
            }
            Operand::I32 => {
                Immediate::I32(i32::try_from(self.leb(Leb::S32)?).map_err(|_| Error::Malformed)?)
            }
            Operand::I64 => {
                Immediate::I64(i64::try_from(self.leb(Leb::S64)?).map_err(|_| Error::Malformed)?)
            }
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
            Operand::Lane => Immediate::U32(u32::from(self.byte()?)),
        };
        Ok(Instruction {
            op,
            arg,
            next: self.pos,
        })
    }
}

#[derive(Clone, Copy)]
enum Leb {
    U32,
    U64,
    S32,
    S33,
    S64,
}

impl Leb {
    const fn bits(self) -> u32 {
        match self {
            Self::U32 | Self::S32 => u32::BITS,
            Self::U64 | Self::S64 => u64::BITS,
            Self::S33 => 33,
        }
    }

    const fn signed(self) -> bool {
        matches!(self, Self::S32 | Self::S33 | Self::S64)
    }
}

pub fn decode(bytes: &[u8], pc: usize) -> Result<Instruction, Error> {
    Reader::new(bytes, pc).instruction()
}
