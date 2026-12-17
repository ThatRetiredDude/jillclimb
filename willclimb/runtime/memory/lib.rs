//! Unaligned little-endian Wasm memory and packed array operations.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

use willclimb_types::{
    Access, Atomic, AtomicKind, MemArg, NaturalAlign, Opcode, Packed, V128_BYTES, ValType,
    opcode as op,
};
use willclimb_value::{Trap, Value};

pub use willclimb_types::PAGE_BYTES as PAGE;

/// Contiguous envelope of writes and compare-exchanges since the last host synchronization.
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

fn location(bytes: &mut [u8], base: Value, arg: MemArg) -> Result<(usize, &mut [u8]), Trap> {
    let addr = effective_address(base, arg)?;
    let memory = bytes.get_mut(addr..).ok_or(Trap::MemoryBounds)?;
    Ok((addr, memory))
}

pub fn notify_address(base: Value, arg: MemArg, len: usize) -> Result<usize, Trap> {
    let addr = effective_address(base, arg)?;
    let n = NaturalAlign::Bits32.bytes();
    if !addr.is_multiple_of(n) {
        return Err(Trap::UnalignedAtomic);
    }
    range(addr, n, len, Trap::MemoryBounds)?;
    Ok(addr)
}

pub fn access(
    bytes: &mut [u8],
    modified: &mut Modified,
    op: Opcode,
    arg: MemArg,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Option<Value>, Trap> {
    if let Some(spec) = Atomic::decode(op) {
        return atomic(&spec, bytes, modified, arg, pop);
    }
    let (access, natural) = Access::decode(op).map_err(|_| Trap::InvalidState)?;
    let n = natural.bytes();
    let result = match access {
        Access::Load(_) => {
            let (_, m) = location(bytes, pop()?, arg)?;
            load(op, m, natural)?
        }
        Access::Store(_) => {
            let rhs = pop()?;
            let (addr, m) = location(bytes, pop()?, arg)?;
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
        Access::LoadLane | Access::StoreLane => {
            let rhs = pop()?;
            let (addr, m) = location(bytes, pop()?, arg)?;
            let mut vec = rhs.v128()?;
            let lane = vec
                .chunks_exact_mut(n)
                .nth(usize::from(arg.lane))
                .ok_or(Trap::InvalidState)?;
            if access == Access::StoreLane {
                copy(m, lane, n)?;
                modified.include(addr..addr.saturating_add(n));
                return Ok(None);
            }
            copy(lane, m, n)?;
            Value::V128(vec)
        }
    };
    Ok(Some(result))
}

fn load(op: Opcode, m: &[u8], natural: NaturalAlign) -> Result<Value, Trap> {
    Ok(match op {
        op::I32_LOAD => Value::I32(i32::from_le_bytes(read(m)?)),
        op::I64_LOAD => Value::I64(i64::from_le_bytes(read(m)?)),
        op::F32_LOAD => Value::F32(u32::from_le_bytes(read(m)?)),
        op::F64_LOAD => Value::F64(u64::from_le_bytes(read(m)?)),
        op::I32_LOAD8_S => Value::I32(i32::from(i8::from_le_bytes(read(m)?))),
        op::I32_LOAD8_U => Value::I32(i32::from(u8::from_le_bytes(read(m)?))),
        op::I32_LOAD16_S => Value::I32(i32::from(i16::from_le_bytes(read(m)?))),
        op::I32_LOAD16_U => Value::I32(i32::from(u16::from_le_bytes(read(m)?))),
        op::I64_LOAD8_S => Value::I64(i64::from(i8::from_le_bytes(read(m)?))),
        op::I64_LOAD8_U => Value::I64(i64::from(u8::from_le_bytes(read(m)?))),
        op::I64_LOAD16_S => Value::I64(i64::from(i16::from_le_bytes(read(m)?))),
        op::I64_LOAD16_U => Value::I64(i64::from(u16::from_le_bytes(read(m)?))),
        op::I64_LOAD32_S => Value::I64(i64::from(i32::from_le_bytes(read(m)?))),
        op::I64_LOAD32_U => Value::I64(i64::from(u32::from_le_bytes(read(m)?))),
        op::V128_LOAD => Value::V128(read(m)?),
        _ if op.between(op::V128_LOAD8X8_S, op::V128_LOAD32X2_U) => {
            let (input, output) = match op {
                op::V128_LOAD8X8_S | op::V128_LOAD8X8_U => (size_of::<u8>(), size_of::<u16>()),
                op::V128_LOAD16X4_S | op::V128_LOAD16X4_U => (size_of::<u16>(), size_of::<u32>()),
                _ => (size_of::<u32>(), size_of::<u64>()),
            };
            let signed = matches!(
                op,
                op::V128_LOAD8X8_S | op::V128_LOAD16X4_S | op::V128_LOAD32X2_S
            );
            let mut vec = [0; V128_BYTES];
            for (dst, src) in vec.chunks_exact_mut(output).zip(
                m.get(..natural.bytes())
                    .ok_or(Trap::MemoryBounds)?
                    .chunks_exact(input),
            ) {
                if signed && src.last().is_some_and(|b| b.cast_signed().is_negative()) {
                    dst.fill(u8::MAX);
                }
                copy(dst, src, input)?;
            }
            Value::V128(vec)
        }
        _ if op.between(op::V128_LOAD8_SPLAT, op::V128_LOAD64_SPLAT) => {
            let n = natural.bytes();
            let mut vec = [0; V128_BYTES];
            for dst in vec.chunks_exact_mut(n) {
                copy(dst, m, n)?;
            }
            Value::V128(vec)
        }
        op::V128_LOAD32_ZERO | op::V128_LOAD64_ZERO => {
            let mut vec = [0; V128_BYTES];
            copy(&mut vec, m, natural.bytes())?;
            Value::V128(vec)
        }
        _ => return Err(Trap::InvalidState),
    })
}

// The store is exclusively borrowed for the entire operation. There are no
// other agents sharing storage. The embedder handles local notifications
// and this agent has no permission to block.
fn atomic(
    spec: &Atomic,
    bytes: &mut [u8],
    modified: &mut Modified,
    arg: MemArg,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Option<Value>, Trap> {
    let (rhs, expected) = match spec.kind {
        AtomicKind::Load | AtomicKind::Notify => (None, None),
        AtomicKind::Wait | AtomicKind::CompareExchange => (Some(pop()?), Some(pop()?)),
        AtomicKind::Store
        | AtomicKind::Exchange
        | AtomicKind::Add
        | AtomicKind::Sub
        | AtomicKind::And
        | AtomicKind::Or
        | AtomicKind::Xor => (Some(pop()?), None),
    };
    let (addr, bytes) = location(bytes, pop()?, arg)?;
    let n = spec.align.bytes();
    if !addr.is_multiple_of(n) {
        return Err(Trap::UnalignedAtomic);
    }
    let mut old = [0; size_of::<u64>()];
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
    let replacement = match (spec.kind, rhs.map(bits).transpose()?) {
        (AtomicKind::Load, _) => return Ok(Some(result)),
        (AtomicKind::Notify, _) | (_, None) => return Err(Trap::InvalidState),
        (AtomicKind::Wait, Some(_)) => return Err(Trap::BlockingWait),
        (AtomicKind::Store | AtomicKind::Exchange, Some(rhs)) => Some(rhs),
        (AtomicKind::Add, Some(rhs)) => Some(lhs.wrapping_add(rhs)),
        (AtomicKind::Sub, Some(rhs)) => Some(lhs.wrapping_sub(rhs)),
        (AtomicKind::And, Some(rhs)) => Some(lhs & rhs),
        (AtomicKind::Or, Some(rhs)) => Some(lhs | rhs),
        (AtomicKind::Xor, Some(rhs)) => Some(lhs ^ rhs),
        (AtomicKind::CompareExchange, Some(rhs)) => {
            let expected = bits(expected.ok_or(Trap::InvalidState)?)?;
            (old.get(..n) == expected.to_le_bytes().get(..n)).then_some(rhs)
        }
    };
    if let Some(value) = replacement {
        copy(bytes, &value.to_le_bytes(), n)?;
    }
    // A comparison's outcome must not change how much the host mirror refreshes.
    modified.include(addr..addr.saturating_add(n));
    Ok((spec.kind != AtomicKind::Store).then_some(result))
}

pub const fn width(ty: Packed) -> Result<usize, Trap> {
    Ok(match ty {
        Packed::I8 => size_of::<u8>(),
        Packed::I16 => size_of::<u16>(),
        Packed::Value(ValType::I32 | ValType::F32) => size_of::<u32>(),
        Packed::Value(ValType::I64 | ValType::F64) => size_of::<u64>(),
        Packed::Value(ValType::V128) => V128_BYTES,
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
        ValType::V128 => Value::V128([0; V128_BYTES]),
        ValType::Ref(_) => Value::Ref(willclimb_value::Reference::Null),
    }
}
