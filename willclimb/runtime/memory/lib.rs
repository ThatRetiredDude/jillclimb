//! Unaligned little-endian Wasm memory and packed array operations.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

use willclimb_types::{Atomic, AtomicKind, MemArg, Packed, ValType};
use willclimb_value::{Trap, Value};

pub const PAGE: usize = 65536;

/// Contiguous envelope of writes since the last host synchronization.
#[derive(Default)]
pub struct Modified(Range<usize>);

impl Modified {
    pub fn include(&mut self, range: Range<usize>) {
        if self.0.is_empty() {
            self.0 = range;
        } else if !range.is_empty() {
            self.0.start = self.0.start.min(range.start);
            self.0.end = self.0.end.max(range.end);
        }
    }

    pub const fn range(&self) -> Range<usize> {
        self.0.start..self.0.end
    }
}

/// Addition here must not wrap, even if the guest uses 32-bit addresses.
pub fn address(v: Value) -> Result<usize, Trap> {
    if let Value::I32(i) = v {
        usize::try_from(i.cast_unsigned()).map_err(|_| Trap::MemoryBounds)
    } else {
        usize::try_from(v.i64()?.cast_unsigned()).map_err(|_| Trap::MemoryBounds)
    }
}

pub fn size(n: usize, wide: bool) -> Result<Value, Trap> {
    if wide {
        Ok(Value::I64(
            u64::try_from(n)
                .map_err(|_| Trap::InvalidState)?
                .cast_signed(),
        ))
    } else {
        Ok(Value::I32(
            u32::try_from(n)
                .map_err(|_| Trap::InvalidState)?
                .cast_signed(),
        ))
    }
}

pub fn range(start: usize, n: usize, len: usize, fault: Trap) -> Result<Range<usize>, Trap> {
    let end = start
        .checked_add(n)
        .filter(|end| *end <= len)
        .ok_or(fault)?;
    Ok(start..end)
}

fn read<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Trap> {
    bytes.first_chunk().copied().ok_or(Trap::MemoryBounds)
}

fn copy(dst: &mut [u8], src: &[u8], n: usize) -> Result<(), Trap> {
    let dst = dst.get_mut(..n).ok_or(Trap::MemoryBounds)?;
    let src = src.get(..n).ok_or(Trap::MemoryBounds)?;
    for (d, s) in dst.iter_mut().zip(src) {
        *d = *s;
    }
    Ok(())
}

fn effective_address(base: Value, arg: MemArg) -> Result<usize, Trap> {
    let offset = usize::try_from(arg.offset).map_err(|_| Trap::MemoryBounds)?;
    address(base)?.checked_add(offset).ok_or(Trap::MemoryBounds)
}

pub fn notify_address(base: Value, arg: MemArg, len: usize) -> Result<usize, Trap> {
    let addr = effective_address(base, arg)?;
    if !addr.is_multiple_of(4) {
        return Err(Trap::UnalignedAtomic);
    }
    range(addr, 4, len, Trap::MemoryBounds)?;
    Ok(addr)
}

pub fn access(
    bytes: &mut [u8],
    modified: &mut Modified,
    op: u32,
    arg: MemArg,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Option<Value>, Trap> {
    let rhs = if matches!(op,0x36..=0x3e|0xfd0b|0xfd54..=0xfd5b|0xff01..=0xff02|0xff17..=0xff4e) {
        pop()?
    } else {
        Value::I32(0)
    };
    let expected = if matches!(op, 0xff01 | 0xff02 | 0xff48..=0xff4e) {
        pop()?
    } else {
        Value::I32(0)
    };
    let addr = effective_address(pop()?, arg)?;
    let m = bytes.get_mut(addr..).ok_or(Trap::MemoryBounds)?;
    let v = match op {
        0xff00..=0xff4e => return atomic(op, addr, m, modified, expected, rhs),
        0x28 => Value::I32(i32::from_le_bytes(read(m)?)),
        0x29 => Value::I64(i64::from_le_bytes(read(m)?)),
        0x2a => Value::F32(u32::from_le_bytes(read(m)?)),
        0x2b => Value::F64(u64::from_le_bytes(read(m)?)),
        0x2c => Value::I32(i32::from(i8::from_le_bytes(read(m)?))),
        0x2d => Value::I32(i32::from(u8::from_le_bytes(read(m)?))),
        0x2e => Value::I32(i32::from(i16::from_le_bytes(read(m)?))),
        0x2f => Value::I32(i32::from(u16::from_le_bytes(read(m)?))),
        0x30 => Value::I64(i64::from(i8::from_le_bytes(read(m)?))),
        0x31 => Value::I64(i64::from(u8::from_le_bytes(read(m)?))),
        0x32 => Value::I64(i64::from(i16::from_le_bytes(read(m)?))),
        0x33 => Value::I64(i64::from(u16::from_le_bytes(read(m)?))),
        0x34 => Value::I64(i64::from(i32::from_le_bytes(read(m)?))),
        0x35 => Value::I64(i64::from(u32::from_le_bytes(read(m)?))),
        0x36..=0x3e | 0xfd0b => {
            let n = match op {
                0x3a | 0x3c => 1,
                0x3b | 0x3d => 2,
                0x36 | 0x38 | 0x3e => 4,
                0xfd0b => 16,
                _ => 8,
            };
            match rhs {
                Value::I32(v) => copy(m, &v.to_le_bytes(), n)?,
                Value::I64(v) => copy(m, &v.to_le_bytes(), n)?,
                Value::F32(v) => copy(m, &v.to_le_bytes(), n)?,
                Value::F64(v) => copy(m, &v.to_le_bytes(), n)?,
                Value::V128(v) => copy(m, &v, n)?,
                Value::Ref(_) => return Err(Trap::InvalidState),
            }
            modified.include(addr..addr.saturating_add(n));
            return Ok(None);
        }
        0xfd00 => Value::V128(read(m)?),
        0xfd01..=0xfd06 => {
            let n = match op {
                0xfd01 | 0xfd02 => 1,
                0xfd03 | 0xfd04 => 2,
                _ => 4,
            };
            let mut vec = [0; 16];
            for (dst, src) in vec
                .chunks_exact_mut(n << 1)
                .zip(m.get(..8).ok_or(Trap::MemoryBounds)?.chunks_exact(n))
            {
                if op & 1 != 0 && src.last().is_some_and(|b| b & 0x80 != 0) {
                    dst.fill(255);
                }
                copy(dst, src, n)?;
            }
            Value::V128(vec)
        }
        0xfd07..=0xfd0a => {
            let n = match op {
                0xfd07 => 1,
                0xfd08 => 2,
                0xfd09 => 4,
                _ => 8,
            };
            let mut vec = [0; 16];
            for dst in vec.chunks_exact_mut(n) {
                copy(dst, m, n)?;
            }
            Value::V128(vec)
        }
        0xfd54..=0xfd5b => {
            let n = 1usize << (op & 3);
            let mut vec = rhs.v128()?;
            let lane = vec
                .chunks_exact_mut(n)
                .nth(usize::from(arg.lane))
                .ok_or(Trap::InvalidState)?;
            if op >= 0xfd58 {
                copy(m, lane, n)?;
                modified.include(addr..addr.saturating_add(n));
                return Ok(None);
            }
            copy(lane, m, n)?;
            Value::V128(vec)
        }
        0xfd5c | 0xfd5d => {
            let mut vec = [0; 16];
            copy(&mut vec, m, if op == 0xfd5c { 4 } else { 8 })?;
            Value::V128(vec)
        }
        _ => return Err(Trap::InvalidState),
    };
    Ok(Some(v))
}

// The store is exclusively borrowed for the entire operation. There are no
// other agents sharing storage. The embedder handles local notifications
// and this agent has no permission to block.
fn atomic(
    op: u32,
    addr: usize,
    bytes: &mut [u8],
    modified: &mut Modified,
    expected: Value,
    rhs: Value,
) -> Result<Option<Value>, Trap> {
    let spec = Atomic::decode(op).ok_or(Trap::InvalidState)?;
    let n = 1usize.checked_shl(spec.align).ok_or(Trap::InvalidState)?;
    if !addr.is_multiple_of(n) {
        return Err(Trap::UnalignedAtomic);
    }
    let mut old = [0; 8];
    copy(&mut old, bytes, n)?;
    let lhs = u64::from_le_bytes(old);
    let bits = |value: Value| match value {
        Value::I32(x) => Ok(u64::from(x.cast_unsigned())),
        Value::I64(x) => Ok(x.cast_unsigned()),
        Value::V128(_) | Value::F32(_) | Value::F64(_) | Value::Ref(_) => Err(Trap::InvalidState),
    };
    let result = if spec.ty == ValType::I32 {
        Value::I32(i32::from_le_bytes(read(&old)?))
    } else {
        Value::I64(lhs.cast_signed())
    };
    let rhs = bits(rhs)?;
    let value = match spec.kind {
        AtomicKind::Notify => return Err(Trap::InvalidState),
        AtomicKind::Wait => return Err(Trap::BlockingWait),
        AtomicKind::Load => return Ok(Some(result)),
        AtomicKind::Store | AtomicKind::Exchange => rhs,
        AtomicKind::Add => lhs.wrapping_add(rhs),
        AtomicKind::Sub => lhs.wrapping_sub(rhs),
        AtomicKind::And => lhs & rhs,
        AtomicKind::Or => lhs | rhs,
        AtomicKind::Xor => lhs ^ rhs,
        AtomicKind::CompareExchange => {
            if old.get(..n) != bits(expected)?.to_le_bytes().get(..n) {
                return Ok(Some(result));
            }
            rhs
        }
    };
    copy(bytes, &value.to_le_bytes(), n)?;
    modified.include(addr..addr.saturating_add(n));
    Ok((spec.kind != AtomicKind::Store).then_some(result))
}

pub const fn width(ty: Packed) -> Result<usize, Trap> {
    Ok(match ty {
        Packed::I8 => 1,
        Packed::I16 => 2,
        Packed::Value(ValType::I32 | ValType::F32) => 4,
        Packed::Value(ValType::I64 | ValType::F64) => 8,
        Packed::Value(ValType::V128) => 16,
        Packed::Value(ValType::Ref(_)) => return Err(Trap::InvalidState),
    })
}

pub fn unpack(bytes: &[u8], ty: Packed) -> Result<Value, Trap> {
    Ok(match ty {
        Packed::I8 => Value::I32(i32::from(u8::from_le_bytes(read(bytes)?))),
        Packed::I16 => Value::I32(i32::from(u16::from_le_bytes(read(bytes)?))),
        Packed::Value(t) => match t {
            ValType::I32 => Value::I32(i32::from_le_bytes(read(bytes)?)),
            ValType::I64 => Value::I64(i64::from_le_bytes(read(bytes)?)),
            ValType::F32 => Value::F32(u32::from_le_bytes(read(bytes)?)),
            ValType::F64 => Value::F64(u64::from_le_bytes(read(bytes)?)),
            ValType::V128 => Value::V128(read(bytes)?),
            ValType::Ref(_) => return Err(Trap::InvalidState),
        },
    })
}

pub const fn zero(ty: ValType) -> Value {
    match ty {
        ValType::I32 => Value::I32(0),
        ValType::I64 => Value::I64(0),
        ValType::F32 => Value::F32(0),
        ValType::F64 => Value::F64(0),
        ValType::V128 => Value::V128([0; 16]),
        ValType::Ref(_) => Value::Ref(willclimb_value::Reference::Null),
    }
}
