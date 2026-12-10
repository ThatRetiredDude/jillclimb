//! Bounded readers for the scalar encodings and instruction operands of Core 3.0.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_types::{
    Block, Bounds, Catch, Error, Field, HeapType, Immediate, Instruction, MemArg, Packed, RefType,
    Span, ValType, size,
};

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
        u32::try_from(self.leb(5, false)?).map_err(|_| Error::Malformed)
    }
    fn u64(&mut self) -> Result<u64, Error> {
        u64::try_from(self.leb(10, false)?).map_err(|_| Error::Malformed)
    }
    fn typeidx(&mut self) -> Result<u32, Error> {
        // A type index in a block or heap type is a non-negative signed s33.
        u32::try_from(self.leb(5, true)?).map_err(|_| Error::Malformed)
    }
    fn leb(&mut self, max: u32, signed: bool) -> Result<i128, Error> {
        // The wide accumulator preserves all padding bits in the last group.
        // The caller checks the decoded range, including sign extension.
        let mut bits = 0;
        let mut shift = 0u32;
        for _ in 0..max {
            let b = self.byte()?;
            bits |= i128::from(b & 127)
                .checked_shl(shift)
                .ok_or(Error::Malformed)?;
            shift = shift.checked_add(7).ok_or(Error::Malformed)?;
            if b < 128 {
                if signed && b >= 64 {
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
        let flags = self.byte()?;
        if flags & !7 != 0 || flags & 3 == 2 {
            return Err(Error::Malformed);
        }
        let min = self.u64()?;
        let max = if flags & 1 != 0 {
            Some(self.u64()?)
        } else {
            None
        };
        Ok(Bounds {
            shared: flags & 2 != 0,
            wide: flags & 4 != 0,
            min,
            max,
        })
    }
    pub fn valtype(&mut self) -> Result<ValType, Error> {
        let ty = match self.peek()? {
            0x7f => ValType::I32,
            0x7e => ValType::I64,
            0x7d => ValType::F32,
            0x7c => ValType::F64,
            0x7b => ValType::V128,
            _ => return self.reftype().map(ValType::Ref),
        };
        self.byte()?;
        Ok(ty)
    }
    pub fn field(&mut self) -> Result<Field, Error> {
        let ty = match self.peek()? {
            0x78 => {
                self.byte()?;
                Packed::I8
            }
            0x77 => {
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
            0x63 | 0x64 => self.byte()? == 0x63,
            0x69..=0x74 => true,
            _ => return Err(Error::Malformed),
        };
        Ok(RefType {
            nullable,
            heap: self.heap()?,
        })
    }
    fn heap(&mut self) -> Result<HeapType, Error> {
        let ty = match self.peek()? {
            0x74 => HeapType::NoExn,
            0x73 => HeapType::NoFunc,
            0x72 => HeapType::NoExtern,
            0x71 => HeapType::None,
            0x70 => HeapType::Func,
            0x6f => HeapType::Extern,
            0x6e => HeapType::Any,
            0x6d => HeapType::Eq,
            0x6c => HeapType::I31,
            0x6b => HeapType::Struct,
            0x6a => HeapType::Array,
            0x69 => HeapType::Exn,
            _ => return self.typeidx().map(HeapType::Type),
        };
        self.byte()?;
        Ok(ty)
    }
    pub fn block(&mut self) -> Result<Block, Error> {
        match self.peek()? {
            0x40 => {
                self.byte()?;
                Ok(Block::Empty)
            }
            0x41..=0x7f => self.valtype().map(Block::Value),
            _ => self.typeidx().map(Block::Type),
        }
    }
    pub fn catch(&mut self) -> Result<Catch, Error> {
        let flags = self.byte()?;
        if flags > 3 {
            return Err(Error::Malformed);
        }
        let tag = if flags < 2 { Some(self.u32()?) } else { None };
        Ok(Catch {
            tag,
            target: self.u32()?,
            reference: flags & 1 != 0,
        })
    }
    fn memarg(&mut self, with_lane: bool) -> Result<Immediate, Error> {
        let flags = self.u32()?;
        if flags >= 128 {
            return Err(Error::Malformed);
        }
        let memory = if flags & 64 != 0 { self.u32()? } else { 0 };
        let offset = self.u64()?;
        let lane = if with_lane { self.byte()? } else { 0 };
        Ok(Immediate::Mem(MemArg {
            memory,
            align: flags & 63,
            offset,
            lane,
        }))
    }
    pub fn instruction(&mut self) -> Result<Instruction, Error> {
        let b = self.byte()?;
        let op = if matches!(b, 0xfb..=0xfe) {
            let ext = self.u32()?;
            let max = match b {
                0xfb => 0x1e,
                0xfc => 0x11,
                0xfe => 0x4e,
                _ => 0x113,
            };
            if ext > max {
                return Err(Error::Malformed);
            }
            // Relaxed SIMD occupies 0xfe00..=0xfe13 in this flattened space.
            let prefix = if b == 0xfe { 0xff } else { b };
            (u32::from(prefix) << 8)
                .checked_add(ext)
                .ok_or(Error::Malformed)?
        } else {
            u32::from(b)
        };
        let arg = match op {
            0x02..=0x04 | 0x06 => Immediate::Block(self.block()?),
            0x07..=0x09
            | 0x18
            | 0x0c
            | 0x0d
            | 0x10
            | 0x12
            | 0x14
            | 0x15
            | 0x20..=0x26
            | 0x3f
            | 0x40
            | 0xd2
            | 0xd5
            | 0xd6
            | 0xfb00
            | 0xfb01
            | 0xfb06
            | 0xfb07
            | 0xfb0b..=0xfb0e
            | 0xfb10
            | 0xfc09
            | 0xfc0b
            | 0xfc0d
            | 0xfc0f..=0xfc11 => Immediate::U32(self.u32()?),
            0x11
            | 0x13
            | 0xfb02..=0xfb05
            | 0xfb08..=0xfb0a
            | 0xfb11..=0xfb13
            | 0xfc08
            | 0xfc0a
            | 0xfc0c
            | 0xfc0e => Immediate::Pair(self.u32()?, self.u32()?),
            0x0e => {
                let count = self.u32()?.checked_add(1).ok_or(Error::Malformed)?;
                let start = self.pos;
                for _ in 0..count {
                    self.u32()?;
                }
                Immediate::List { start, count }
            }
            0x1c => {
                let count = self.u32()?;
                let start = self.pos;
                for _ in 0..count {
                    self.valtype()?;
                }
                Immediate::List { start, count }
            }
            0x1f => {
                let bt = self.block()?;
                let count = self.u32()?;
                let start = self.pos;
                for _ in 0..count {
                    self.catch()?;
                }
                Immediate::Try(bt, start, count)
            }
            0x28..=0x3e | 0xfd00..=0xfd0b | 0xfd5c | 0xfd5d | 0xff00..=0xff02 | 0xff10..=0xff4e => {
                self.memarg(false)?
            }
            0xfd54..=0xfd5b => self.memarg(true)?,
            0xff03 if self.byte()? == 0 => Immediate::None,
            0x41 => {
                Immediate::I32(i32::try_from(self.leb(5, true)?).map_err(|_| Error::Malformed)?)
            }
            0x42 => {
                Immediate::I64(i64::try_from(self.leb(10, true)?).map_err(|_| Error::Malformed)?)
            }
            0x43 => Immediate::F32(u32::from_le_bytes(self.fixed()?)),
            0x44 => Immediate::F64(u64::from_le_bytes(self.fixed()?)),
            0xd0 | 0xfb14..=0xfb17 => Immediate::Heap(self.heap()?),
            0xfb18 | 0xfb19 => {
                let flags = self.byte()?;
                if flags > 3 {
                    return Err(Error::Malformed);
                }
                Immediate::Cast {
                    target: self.u32()?,
                    from: RefType {
                        nullable: flags & 1 != 0,
                        heap: self.heap()?,
                    },
                    to: RefType {
                        nullable: flags & 2 != 0,
                        heap: self.heap()?,
                    },
                }
            }
            0xfd0c | 0xfd0d => Immediate::V128(self.fixed()?),
            0xfd15..=0xfd22 => Immediate::U32(u32::from(self.byte()?)),
            0xfd9a
            | 0xfda2
            | 0xfda5
            | 0xfda6
            | 0xfdaf
            | 0xfdb0
            | 0xfdb2..=0xfdb4
            | 0xfdbb
            | 0xfdc2
            | 0xfdc5
            | 0xfdc6
            | 0xfdcf
            | 0xfdd0
            | 0xfdd2..=0xfdd4
            | 0xfde2
            | 0xfdee => return Err(Error::Malformed),
            0
            | 1
            | 5
            | 0x0a
            | 0x0b
            | 0x0f
            | 0x19
            | 0x1a
            | 0x1b
            | 0x45..=0xc4
            | 0xd1
            | 0xd3
            | 0xd4
            | 0xfb0f
            | 0xfb1a..=0xfb1e
            | 0xfc00..=0xfc07
            | 0xfd0e..=0xfd14
            | 0xfd23..=0xfd53
            | 0xfd5e..=0xfe13 => Immediate::None,
            _ => return Err(Error::Malformed),
        };
        Ok(Instruction {
            op,
            arg,
            next: self.pos,
        })
    }
}

pub fn decode(bytes: &[u8], pc: usize) -> Result<Instruction, Error> {
    Reader::new(bytes, pc).instruction()
}
