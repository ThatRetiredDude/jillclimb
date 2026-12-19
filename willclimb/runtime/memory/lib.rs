//! Unaligned little-endian Wasm memory and packed array operations.
#![no_std]
#![forbid(unsafe_code)]

// Keep even the instruction handlers outside the module with raw mutable
// access. Borrowing a destination records its exact bounds before any write.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod writes {
    use super::{Range, Trap, Value, range};

    /// Contiguous envelope of writes and compare-exchanges since the last host synchronization.
    #[derive(Default)]
    pub struct Modified(Range<usize>);

    impl Modified {
        pub const fn restored(pending: Range<usize>) -> Self {
            Self(pending)
        }

        fn include(&mut self, range: Range<usize>) {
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

    /// Memory and table copies share overlap handling. Only linear memory
    /// has a write log, and its destination must always borrow that log.
    pub trait Element: Copy {
        type Log<'a>: Send;
        const BOUNDS: Trap;
        fn record(log: &mut Self::Log<'_>, to: Range<usize>);
    }

    impl Element for u8 {
        type Log<'a> = &'a mut Modified;
        const BOUNDS: Trap = Trap::MemoryBounds;

        fn record(log: &mut Self::Log<'_>, to: Range<usize>) {
            log.include(to);
        }
    }

    impl Element for Value {
        type Log<'a> = ();
        const BOUNDS: Trap = Trap::TableBounds;

        fn record(_: &mut (), _: Range<usize>) {}
    }

    pub struct Writes<'a, T: Element> {
        slice: &'a mut [T],
        modified: T::Log<'a>,
    }

    impl<'a> Writes<'a, u8> {
        pub const fn memory(slice: &'a mut [u8], modified: &'a mut Modified) -> Self {
            Self { slice, modified }
        }

        pub fn into_mut(self) -> &'a mut [u8] {
            self.modified.include(0..self.slice.len());
            self.slice
        }

        pub(super) fn store(&mut self, addr: usize, src: &[u8], n: usize) -> Result<(), Trap> {
            let src = src.get(..n).ok_or(Trap::MemoryBounds)?;
            let to = range(addr, n, self.slice.len(), Trap::MemoryBounds)?;
            self.get_mut(to)
                .ok_or(Trap::MemoryBounds)?
                .copy_from_slice(src);
            Ok(())
        }
    }

    impl<'a> Writes<'a, Value> {
        pub const fn table(slice: &'a mut [Value]) -> Self {
            Self {
                slice,
                modified: (),
            }
        }
    }

    impl<T: Element> Writes<'_, T> {
        pub const fn read(&self) -> &[T] {
            self.slice
        }

        pub fn get_mut(&mut self, to: Range<usize>) -> Option<&mut [T]> {
            let dst = self.slice.get_mut(to.clone())?;
            T::record(&mut self.modified, to);
            Some(dst)
        }

        pub fn copy_within(&mut self, from: Range<usize>, offset: usize) -> Result<(), Trap> {
            let len = self
                .slice
                .get(from.clone())
                .ok_or(Trap::InvalidState)?
                .len();
            let to = range(offset, len, self.slice.len(), Trap::InvalidState)?;
            let window = self
                .slice
                .get_mut(from.start.min(offset)..from.end.max(to.end))
                .ok_or(Trap::InvalidState)?;
            T::record(&mut self.modified, to);
            copy_within(window, len, offset > from.start)
        }
    }

    // One range begins at zero and the other ends at the window boundary.
    // Keep the bounds proof with the copy outside the async state machine.
    #[inline(never)]
    fn copy_within<T>(window: &mut [T], len: usize, right: bool) -> Result<(), Trap>
    where
        T: Copy,
    {
        let gap = window.len().checked_sub(len).ok_or(Trap::InvalidState)?;
        if right {
            window.copy_within(..len, gap);
        } else {
            window.copy_within(gap.., 0);
        }
        Ok(())
    }
}

use core::ops::Range;

use willclimb_types::{
    Access, Atomic, AtomicKind, AtomicUpdate, AtomicWidth, Load, MemArg, MemoryLane, NOTIFY_WIDTH,
    Store, V128_BYTES, ValType,
};
use willclimb_value::{Trap, Value};

pub use willclimb_types::PAGE_BYTES as PAGE;

pub use writes::{Element, Modified, Writes};

/// Finish reading host stack storage before admitting writable memory.
/// Execution consumes the selected instruction and cannot ask for more operands.
pub enum Pending {
    Read(Reading),
    Write(Writing),
}

impl Pending {
    pub fn pop(
        access: Access,
        arg: MemArg,
        mut pop: impl FnMut() -> Result<Value, Trap>,
    ) -> Result<Self, Trap> {
        let read = |operation, base| {
            Self::Read(Reading {
                base,
                arg,
                operation,
            })
        };
        let operation = match access {
            Access::Load(op) => return Ok(read(Source::Load(op), pop()?)),
            Access::LoadLane(lane) => return Ok(read(Source::Lane(lane, pop()?), pop()?)),
            Access::Store(op) => Operation::Store(op, pop()?),
            Access::StoreLane(lane) => Operation::StoreLane(lane, pop()?),
            Access::Atomic(spec) => {
                let width = spec.width();
                let bits = |value: Value| -> Result<u64, Trap> {
                    if width.ty() == ValType::I32 {
                        Ok(u64::from(value.i32()?.cast_unsigned()))
                    } else {
                        Ok(value.i64()?.cast_unsigned())
                    }
                };
                let action = match spec {
                    Atomic::Wait32 | Atomic::Wait64 => {
                        pop()?.i64()?;
                        bits(pop()?)?;
                        return Ok(read(Source::Wait(width), pop()?));
                    }
                    Atomic::Integer(kind, _) => match kind {
                        AtomicKind::Load => return Ok(read(Source::Atomic(width), pop()?)),
                        AtomicKind::Store => AtomicAction::Store(bits(pop()?)?),
                        AtomicKind::Update(op) => AtomicAction::Update(op, bits(pop()?)?),
                        AtomicKind::CompareExchange => AtomicAction::CompareExchange {
                            replacement: bits(pop()?)?,
                            expected: bits(pop()?)?,
                        },
                    },
                };
                Operation::Atomic(width, action)
            }
        };
        Ok(Self::Write(Writing {
            base: pop()?,
            arg,
            operation,
        }))
    }
}

/// A load holds no destination or write log.
pub struct Reading {
    base: Value,
    arg: MemArg,
    operation: Source,
}

impl Reading {
    pub fn execute(self, memory: &[u8]) -> Result<Value, Trap> {
        let (addr, bytes) = location(memory, self.base, self.arg)?;
        match self.operation {
            Source::Load(op) => load(op, bytes),
            Source::Lane(index, rhs) => {
                let mut vec = rhs.v128()?;
                let lane = index.select(&mut vec).ok_or(Trap::InvalidState)?;
                let n = lane.len();
                copy(lane, bytes, n)?;
                Ok(Value::V128(vec))
            }
            Source::Atomic(width) => Ok(atomic_read(width, addr, bytes)?.1),
            Source::Wait(width) => {
                atomic_read(width, addr, bytes)?;
                Err(Trap::BlockingWait)
            }
        }
    }
}

enum Source {
    Load(Load),
    Lane(MemoryLane, Value),
    Atomic(AtomicWidth),
    Wait(AtomicWidth),
}

/// All mutations, including failed compare-exchanges, require tracked storage.
pub struct Writing {
    base: Value,
    arg: MemArg,
    operation: Operation,
}

impl Writing {
    pub fn execute(self, mut memory: Writes<'_, u8>) -> Result<Option<Value>, Trap> {
        let (addr, _) = location(memory.read(), self.base, self.arg)?;
        match self.operation {
            Operation::Atomic(width, action) => atomic(width, action, memory, addr),
            Operation::Store(op, rhs) => {
                let n = op.shape().1.bytes();
                match (op.shape().0, rhs) {
                    (ValType::I32, Value::I32(v)) => memory.store(addr, &v.to_le_bytes(), n)?,
                    (ValType::I64, Value::I64(v)) => memory.store(addr, &v.to_le_bytes(), n)?,
                    (ValType::F32, Value::F32(v)) => memory.store(addr, &v.to_le_bytes(), n)?,
                    (ValType::F64, Value::F64(v)) => memory.store(addr, &v.to_le_bytes(), n)?,
                    (ValType::V128, Value::V128(v)) => memory.store(addr, &v, n)?,
                    _ => return Err(Trap::InvalidState),
                }
                Ok(None)
            }
            Operation::StoreLane(index, rhs) => {
                let mut vec = rhs.v128()?;
                let lane = index.select(&mut vec).ok_or(Trap::InvalidState)?;
                memory.store(addr, lane, lane.len())?;
                Ok(None)
            }
        }
    }
}

enum Operation {
    Store(Store, Value),
    StoreLane(MemoryLane, Value),
    Atomic(AtomicWidth, AtomicAction),
}

/// Every write carries its operands before touching memory.
#[derive(Clone, Copy)]
enum AtomicAction {
    Store(u64),
    Update(AtomicUpdate, u64),
    CompareExchange { expected: u64, replacement: u64 },
}

#[derive(Clone, Copy)]
enum Widen {
    Byte,
    Half,
    Word,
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

fn location(bytes: &[u8], base: Value, arg: MemArg) -> Result<(usize, &[u8]), Trap> {
    let addr = effective_address(base, arg)?;
    let memory = bytes.get(addr..).ok_or(Trap::MemoryBounds)?;
    Ok((addr, memory))
}

pub fn notify_address(base: Value, arg: MemArg, len: usize) -> Result<usize, Trap> {
    let addr = effective_address(base, arg)?;
    let n = NOTIFY_WIDTH.align().bytes();
    if !addr.is_multiple_of(n) {
        return Err(Trap::UnalignedAtomic);
    }
    range(addr, n, len, Trap::MemoryBounds)?;
    Ok(addr)
}

fn load(op: Load, m: &[u8]) -> Result<Value, Trap> {
    let natural = op.shape().1;
    Ok(match op {
        Load::I32 => Value::I32(i32::from_le_bytes(read(m)?)),
        Load::I64 => Value::I64(i64::from_le_bytes(read(m)?)),
        Load::F32 => Value::F32(u32::from_le_bytes(read(m)?)),
        Load::F64 => Value::F64(u64::from_le_bytes(read(m)?)),
        Load::I32Bits8S => Value::I32(i32::from(i8::from_le_bytes(read(m)?))),
        Load::I32Bits8U => Value::I32(i32::from(u8::from_le_bytes(read(m)?))),
        Load::I32Bits16S => Value::I32(i32::from(i16::from_le_bytes(read(m)?))),
        Load::I32Bits16U => Value::I32(i32::from(u16::from_le_bytes(read(m)?))),
        Load::I64Bits8S => Value::I64(i64::from(i8::from_le_bytes(read(m)?))),
        Load::I64Bits8U => Value::I64(i64::from(u8::from_le_bytes(read(m)?))),
        Load::I64Bits16S => Value::I64(i64::from(i16::from_le_bytes(read(m)?))),
        Load::I64Bits16U => Value::I64(i64::from(u16::from_le_bytes(read(m)?))),
        Load::I64Bits32S => Value::I64(i64::from(i32::from_le_bytes(read(m)?))),
        Load::I64Bits32U => Value::I64(i64::from(u32::from_le_bytes(read(m)?))),
        Load::V128 => Value::V128(read(m)?),
        Load::V128Bits8x8S => widen(m, Widen::Byte, true)?,
        Load::V128Bits8x8U => widen(m, Widen::Byte, false)?,
        Load::V128Bits16x4S => widen(m, Widen::Half, true)?,
        Load::V128Bits16x4U => widen(m, Widen::Half, false)?,
        Load::V128Bits32x2S => widen(m, Widen::Word, true)?,
        Load::V128Bits32x2U => widen(m, Widen::Word, false)?,
        Load::V128Bits8Splat
        | Load::V128Bits16Splat
        | Load::V128Bits32Splat
        | Load::V128Bits64Splat => {
            let n = natural.bytes();
            let mut vec = [0; V128_BYTES];
            for dst in vec.chunks_exact_mut(n) {
                copy(dst, m, n)?;
            }
            Value::V128(vec)
        }
        Load::V128Bits32Zero | Load::V128Bits64Zero => {
            let mut vec = [0; V128_BYTES];
            copy(&mut vec, m, natural.bytes())?;
            Value::V128(vec)
        }
    })
}

fn widen(m: &[u8], width: Widen, signed: bool) -> Result<Value, Trap> {
    let (input, output) = match width {
        Widen::Byte => (size_of::<u8>(), size_of::<u16>()),
        Widen::Half => (size_of::<u16>(), size_of::<u32>()),
        Widen::Word => (size_of::<u32>(), size_of::<u64>()),
    };
    let mut vec = [0; V128_BYTES];
    for (dst, src) in vec.chunks_exact_mut(output).zip(
        m.get(..size_of::<u64>())
            .ok_or(Trap::MemoryBounds)?
            .chunks_exact(input),
    ) {
        if signed && src.last().is_some_and(|b| b.cast_signed().is_negative()) {
            dst.fill(u8::MAX);
        }
        copy(dst, src, input)?;
    }
    Ok(Value::V128(vec))
}

// The store is exclusively borrowed for the entire operation. There are no
// other agents sharing storage. The embedder handles local notifications
// and this agent has no permission to block.
fn atomic_read(width: AtomicWidth, addr: usize, bytes: &[u8]) -> Result<(u64, Value), Trap> {
    let n = width.align().bytes();
    if !addr.is_multiple_of(n) {
        return Err(Trap::UnalignedAtomic);
    }
    let mut old = [0; size_of::<u64>()];
    copy(&mut old, bytes, n)?;
    let lhs = u64::from_le_bytes(old);
    let result = if width.ty() == ValType::I32 {
        Value::I32(i32::from_le_bytes(read(&old)?))
    } else {
        Value::I64(lhs.cast_signed())
    };
    Ok((lhs, result))
}

fn atomic(
    width: AtomicWidth,
    action: AtomicAction,
    mut memory: Writes<'_, u8>,
    addr: usize,
) -> Result<Option<Value>, Trap> {
    let bytes = memory.read().get(addr..).ok_or(Trap::MemoryBounds)?;
    let (lhs, result) = atomic_read(width, addr, bytes)?;
    let n = width.align().bytes();
    let value = match action {
        AtomicAction::Store(rhs) => rhs,
        AtomicAction::Update(op, rhs) => match op {
            AtomicUpdate::Exchange => rhs,
            AtomicUpdate::Add => lhs.wrapping_add(rhs),
            AtomicUpdate::Sub => lhs.wrapping_sub(rhs),
            AtomicUpdate::And => lhs & rhs,
            AtomicUpdate::Or => lhs | rhs,
            AtomicUpdate::Xor => lhs ^ rhs,
        },
        AtomicAction::CompareExchange {
            expected,
            replacement,
        } => {
            if lhs.to_le_bytes().get(..n) != expected.to_le_bytes().get(..n) {
                // Refresh the same lane on both outcomes without storing on a miss.
                memory
                    .get_mut(range(addr, n, memory.read().len(), Trap::MemoryBounds)?)
                    .ok_or(Trap::MemoryBounds)?;
                return Ok(Some(result));
            }
            replacement
        }
    };
    memory.store(addr, &value.to_le_bytes(), n)?;
    Ok((!matches!(action, AtomicAction::Store(_))).then_some(result))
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
