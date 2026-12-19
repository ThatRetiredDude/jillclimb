//! Check private slots in a restored, verified guest register window.
#![no_std]

use core::cmp::Ordering;
use core::ops::Range;

use jillclimb_bytecode::{
    Constant, ConstantId, FunctionId, Instruction, Program, Target, VerificationAccess,
    VerificationSlot,
};
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{ForInId, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_suspension::Saved;
use jillclimb_value::Value;

/// Scope depths and the private register index for this image. Nothing in
/// the callback can change the rows or retarget them to different code.
pub struct FrameLayout<'a, B> {
    code: &'a Program<B>,
    rows: &'a [VerificationSlot],
}

impl<B> FrameLayout<'_, B> {
    pub const fn code(&self) -> &Program<B> {
        self.code
    }

    pub fn parameters(&self, pc: Target, depth: u32) -> Option<bool> {
        let slot = self.rows.get(usize::try_from(pc.0).ok()?)?;
        (slot.depth() == Some(depth)).then_some(slot.has_parameters())
    }
}

pub enum Registers<'a> {
    Mark(&'a [Value]),
    Rewrite(&'a mut [Value]),
}

struct Region<'a, B> {
    code: &'a Program<B>,
    pcs: Range<u32>,
    count: u32,
}

impl<'a, B> Region<'a, B>
where
    B: AsRef<[u8]>,
{
    fn new<E>(code: &'a Program<B>, function: Option<FunctionId>) -> Result<Self, Fault<E>> {
        let bounds = code.bounds(function).ok_or(Fault::InvalidState)?;
        let count = if let Some(id) = function {
            code.function(id).ok_or(Fault::InvalidState)?.registers
        } else {
            code.layout().registers
        };
        Ok(Self {
            code,
            pcs: bounds.start.0..bounds.end.0,
            count,
        })
    }

    fn indices<E>(&self) -> Result<Range<usize>, Fault<E>> {
        let start = usize::try_from(self.pcs.start).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(self.pcs.end).map_err(|_| Fault::Overflow)?;
        Ok(start..end)
    }

    fn access<E>(&self, instruction: Instruction) -> Result<Option<Access<'static>>, Fault<E>> {
        let (at, slot) = if let Instruction::ForInStart { dst, .. } = instruction {
            (dst.register(self.count), Slot::Enumeration)
        } else if let Instruction::StartList { list } = instruction {
            (list.register(self.count), Slot::List)
        } else if let Instruction::ResolveName { dst, name } = instruction {
            let [_, base] = dst.pair(self.count).ok_or(Fault::InvalidState)?;
            (Some(base), Slot::Literal(name))
        } else if let Instruction::ForInNext { enumerator: id, .. }
        | Instruction::AppendList { list: id, .. }
        | Instruction::CallList { list: id, .. } = instruction
        {
            (id.register(self.count), Slot::Read)
        } else if let Instruction::WithBase { reference, .. }
        | Instruction::GetResolved { reference, .. }
        | Instruction::PutResolved { reference, .. } = instruction
        {
            let [_, base] = reference.pair(self.count).ok_or(Fault::InvalidState)?;
            (Some(base), Slot::Read)
        } else {
            return Ok(None);
        };
        Ok(Some(Access {
            at: at.ok_or(Fault::InvalidState)?.0,
            slot,
        }))
    }

    fn key<E>(&self, pc: u32) -> Result<Access<'static>, Fault<E>> {
        let instruction = self
            .code
            .instruction(Target(pc))
            .ok_or(Fault::InvalidState)?;
        self.access(instruction)?.ok_or(Fault::InvalidState)
    }

    fn name<E>(&self, id: ConstantId) -> Result<impl ExactSizeIterator<Item = u16> + '_, Fault<E>> {
        let Some(Constant::String(text)) = self.code.constant(id) else {
            return Err(Fault::InvalidState);
        };
        self.code.text(text).ok_or(Fault::InvalidState)
    }

    // The name and base of a reference occupy adjacent private slots.
    // A base matches any spelling; a name must match a producer exactly.
    fn compare<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        pc: u32,
        other: Access<'_>,
    ) -> Result<Ordering, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.check()?;
        let a = self.key(pc)?;
        let order = (a.at, a.slot.kind()).cmp(&(other.at, other.slot.kind()));
        if order == Ordering::Equal
            && let Slot::Literal(name) = a.slot
        {
            match other.slot {
                Slot::Literal(id) if id != name => {
                    return compare_names(input, self.name(name)?, self.name(id)?);
                }
                Slot::Name(units) => {
                    return compare_names(input, self.name(name)?, units.iter().copied());
                }
                Slot::Read | Slot::Enumeration | Slot::List | Slot::Base | Slot::Literal(_) => {}
            }
        }
        Ok(order)
    }

    fn prepare<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        layout: &mut [VerificationSlot],
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut count = 0;
        let mut parameters = None;
        let rows = layout.get_mut(self.indices()?).ok_or(Fault::Capacity)?;
        for (i, pc) in self.pcs.clone().enumerate() {
            input.check()?;
            let instruction = self
                .code
                .instruction(Target(pc))
                .ok_or(SnapshotError::Invalid)?;
            // Only an earlier EnterBody can change this PC's variable scope.
            rows.get_mut(i)
                .ok_or(Fault::Capacity)?
                .start_layout(parameters.unwrap_or(false));
            if let Instruction::EnterBody {
                parameter_expressions,
            } = instruction
            {
                parameters.get_or_insert(parameter_expressions);
            }
            if self.access(instruction)?.is_some() {
                *rows.get_mut(count).ok_or(Fault::Capacity)?.access_mut() = pc;
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        // Only access PCs move. Lexical depths and body markers must
        // stay at the original instructions, including unreachable ones.
        jillclimb_index_sort::sort(
            rows.get_mut(..count).ok_or(Fault::Capacity)?,
            |row| Some(row.access_mut()),
            |a, b| self.compare(input, a, self.key(b)?),
        )
    }

    // Reused registers and overlapping pairs can leave a dormant half.
    // Probe each initialized slot independently, in its own function.
    fn check<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut rows: &[VerificationSlot],
        ordinal: u32,
        slot: Slot<'_>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let at = if matches!(slot, Slot::Name(_)) {
            ordinal.checked_sub(1).ok_or(SnapshotError::Invalid)?
        } else {
            ordinal
        };
        while !rows.is_empty() {
            input.check()?;
            let (left, rest) = rows
                .split_at_checked(rows.len() >> 1)
                .ok_or(Fault::Capacity)?;
            let (middle, right) = rest.split_first().ok_or(Fault::Capacity)?;
            let Some(pc) = middle.access() else {
                rows = left;
                continue;
            };
            rows = match self.compare(input, pc, Access { at, slot })? {
                Ordering::Less => right,
                Ordering::Greater => left,
                Ordering::Equal => return Ok(()),
            };
        }
        Err(SnapshotError::Invalid)
    }
}

#[derive(Clone, Copy)]
struct Access<'a> {
    at: u32,
    slot: Slot<'a>,
}

#[derive(Clone, Copy)]
enum Slot<'a> {
    Enumeration,
    List,
    Name(&'a [u16]),
    Base,
    Literal(ConstantId),
    Read,
}

impl Slot<'_> {
    const fn kind(self) -> u8 {
        match self {
            Self::Enumeration => 0,
            Self::List => 1,
            Self::Name(_) | Self::Base | Self::Literal(_) => 2,
            Self::Read => 3,
        }
    }
}

fn compare_names<H, R>(
    input: &mut Decoder<'_, H, R>,
    a: impl ExactSizeIterator<Item = u16>,
    b: impl ExactSizeIterator<Item = u16>,
) -> Result<Ordering, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let length = a.len().cmp(&b.len());
    if length != Ordering::Equal {
        return Ok(length);
    }
    for (a, b) in a.zip(b) {
        input.check()?;
        if a != b {
            return Ok(a.cmp(&b));
        }
    }
    Ok(Ordering::Equal)
}

/// Only publish the flow worklist after every function's private index is
/// complete. Reuse the same scratch allocation for both passes.
pub fn with_layout<H, R, B>(
    code: &Program<B>,
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, R>,
    check: impl FnOnce(
        &mut Decoder<'_, H, R>,
        FrameLayout<'_, B>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    + Send,
) -> impl Future<Output = Result<(), SnapshotError<H::Error, R::Error>>>
where
    H: Host + VerificationAccess<VerificationError = <H as Host>::Error>,
    R: Reader,
    B: AsRef<[u8]> + Sync,
{
    code.check_snapshot_frames(host, budget, input, move |input, rows| {
        Region::new(code, None)?.prepare(input, rows)?;
        for id in 0..code.sections().functions {
            input.check()?;
            Region::new(code, Some(FunctionId(id)))?.prepare(input, rows)?;
        }
        check(input, FrameLayout { code, rows })
    })
}

/// Numeric values in the verified private suffix represent scope IDs.
/// An identical number in a public register must stay unchanged.
pub fn gc_registers<B>(
    code: &Program<B>,
    function: Option<FunctionId>,
    registers: Registers<'_>,
    gc: &mut jillclimb_gc::Gc<'_>,
) -> jillclimb_gc::Result
where
    B: AsRef<[u8]>,
{
    let region = Region::new(code, function)?;
    let mut first = region.count;
    for pc in region.pcs.clone() {
        gc.check()?;
        let instruction = code.instruction(Target(pc)).ok_or(Fault::InvalidState)?;
        if let Some(access) = region.access(instruction)? {
            first = first.min(access.at);
        }
    }
    let first = usize::try_from(first).map_err(|_| Fault::Overflow)?;
    let mut visit = |i: usize, value: &mut Value| -> jillclimb_gc::Result {
        gc.check()?;
        if i >= first
            && let Value::Number(n) = value
        {
            let id = jillclimb_reference_slot::scope_index(*n).ok_or(Fault::InvalidState)?;
            *n = f64::from(gc.index(jillclimb_gc::Space::Environment, id)?);
        } else {
            *value = gc.value(*value)?;
        }
        Ok(())
    };
    match registers {
        Registers::Mark(values) => {
            for (i, mut value) in values.iter().copied().enumerate() {
                visit(i, &mut value)?;
            }
        }
        Registers::Rewrite(values) => {
            for (i, value) in values.iter_mut().enumerate() {
                visit(i, value)?;
            }
        }
    }
    Ok(())
}

/// Verify the private suffix and return only guest-accessible registers.
/// The bytecode verifier guarantees every guest operand and call window is
/// below every private producer. Unwritten registers start as undefined.
pub fn public<'a, H, R, B, C>(
    input: &mut Decoder<'_, H, R>,
    layout: &FrameLayout<'_, B>,
    function: Option<FunctionId>,
    heap: &Heap<H>,
    scopes: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    saved: &Saved<'a, C>,
) -> Result<&'a [Value], SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    R: Reader,
    B: AsRef<[u8]>,
    C: Copy,
{
    let region = Region::new(layout.code, function)?;
    let rows = layout.rows.get(region.indices()?).ok_or(Fault::Capacity)?;
    let count = region.count;
    if usize::try_from(count).ok() != Some(saved.registers.len()) {
        return Err(SnapshotError::Invalid);
    }
    let first = match rows.first().and_then(|row| row.access()) {
        Some(pc) => region.key(pc)?.at,
        None => count,
    };
    let (public, private) = saved
        .registers
        .split_at_checked(usize::try_from(first).map_err(|_| SnapshotError::Invalid)?)
        .ok_or(SnapshotError::Invalid)?;
    for (ordinal, &value) in (first..count).zip(private) {
        input.check()?;
        let slot = match value {
            Value::Undefined => continue,
            Value::String(id) => Slot::Name(heap.string(id)?),
            Value::Number(n) => {
                // Inactive references can point to a previous loop iteration.
                // The VM checks ancestry and the binding on every actual use.
                let Some(id) = jillclimb_reference_slot::scope_index(n) else {
                    return Err(SnapshotError::Invalid);
                };
                scopes.environment(id)?;
                Slot::Base
            }
            Value::Null => Slot::Base,
            Value::Object(id) => {
                // The final pass claims each token once across all windows.
                match heap.for_in(ForInId(id.index())) {
                    Ok(_) => Slot::Enumeration,
                    Err(Fault::InvalidState) => {
                        heap.argument_list(value)?;
                        Slot::List
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Value::Boolean(_) | Value::Symbol(_) | Value::BigInt(_) => {
                return Err(SnapshotError::Invalid);
            }
        };
        region.check(input, rows, ordinal, slot)?;
    }
    Ok(public)
}
