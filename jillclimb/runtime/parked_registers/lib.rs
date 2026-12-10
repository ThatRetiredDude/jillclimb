//! Check private slots in a restored, verified guest register window.
#![no_std]

use core::ops::Range;

use jillclimb_bytecode::{
    Constant, ConstantId, FunctionId, Instruction, Program, Register, Target,
};
use jillclimb_environment::{EnvironmentArena, ScopeBuffer};
use jillclimb_heap::{ForInId, Heap, HeapHost};
use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_suspension::{ParkedFrames, Saved, Slot as SuspensionSlot};
use jillclimb_value::Value;

struct Region<'a, B> {
    code: &'a Program<B>,
    pcs: Range<u32>,
    count: u32,
}

impl<B> Region<'_, B>
where
    B: AsRef<[u8]>,
{
    fn access<E>(&self, pc: u32) -> Result<Option<Access>, Fault<E>> {
        let instruction = self
            .code
            .instruction(Target(pc))
            .ok_or(Fault::InvalidState)?;
        let access = if let Instruction::ForInStart { dst, .. } = instruction {
            Access::Enumeration(dst.register(self.count).ok_or(Fault::InvalidState)?)
        } else if let Instruction::StartList { list } = instruction {
            Access::List(list.register(self.count).ok_or(Fault::InvalidState)?)
        } else if let Instruction::ResolveName { dst, name } = instruction {
            let [text, base] = dst.pair(self.count).ok_or(Fault::InvalidState)?;
            Access::Reference { text, base, name }
        } else if let Instruction::ForInNext { enumerator: id, .. }
        | Instruction::AppendList { list: id, .. }
        | Instruction::CallList { list: id, .. } = instruction
        {
            Access::Read(id.register(self.count).ok_or(Fault::InvalidState)?)
        } else if let Instruction::WithBase { reference, .. }
        | Instruction::GetResolved { reference, .. }
        | Instruction::PutResolved { reference, .. } = instruction
        {
            let [_, base] = reference.pair(self.count).ok_or(Fault::InvalidState)?;
            Access::Read(base)
        } else {
            return Ok(None);
        };
        Ok(Some(access))
    }

    // Private slots can be reused and overlapping reference pairs can leave
    // a dormant half. Check each initialized slot against its own producers.
    fn check<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        at: Register,
        slot: Slot<'_>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        for pc in self.pcs.clone() {
            input.check()?;
            let Some(producer) = self.access(pc)? else {
                continue;
            };
            if let Access::Reference { text, name, .. } = producer
                && text == at
                && let Slot::Name(units) = slot
            {
                let Some(Constant::String(expected)) = self.code.constant(name) else {
                    return Err(SnapshotError::Invalid);
                };
                let expected = self.code.text(expected).ok_or(SnapshotError::Invalid)?;
                if expected.len() == units.len() {
                    let mut same = true;
                    for (a, b) in expected.zip(units) {
                        input.check()?;
                        if a != *b {
                            same = false;
                            break;
                        }
                    }
                    if same {
                        return Ok(());
                    }
                }
            } else if producer.first() == at
                && matches!(
                    (producer, slot),
                    (Access::Enumeration(_), Slot::Enumeration)
                        | (Access::List(_), Slot::List)
                        | (Access::Reference { .. }, Slot::Base)
                )
            {
                return Ok(());
            }
        }
        Err(SnapshotError::Invalid)
    }
}

#[derive(Clone, Copy)]
enum Access {
    Read(Register),
    Enumeration(Register),
    List(Register),
    Reference {
        text: Register,
        base: Register,
        name: ConstantId,
    },
}

impl Access {
    const fn first(self) -> Register {
        match self {
            Self::Read(id)
            | Self::Enumeration(id)
            | Self::List(id)
            | Self::Reference { base: id, .. } => id,
        }
    }
}

#[derive(Clone, Copy)]
enum Slot<'a> {
    Enumeration,
    List,
    Name(&'a [u16]),
    Base,
}

/// Verify the private suffix and return only guest-accessible registers.
/// The bytecode verifier guarantees every guest operand and call window is
/// below every private producer. Unwritten registers start as undefined.
pub fn public<'a, H, R, B, C, V, S>(
    input: &mut Decoder<'_, H, R>,
    code: &Program<B>,
    function: Option<FunctionId>,
    heap: &Heap<H>,
    scopes: &EnvironmentArena<impl ScopeBuffer, H::Error>,
    earlier: &ParkedFrames<C, V, S>,
    saved: &Saved<'a, C>,
) -> Result<&'a [Value], SnapshotError<H::Error, R::Error>>
where
    H: HeapHost,
    V: AsRef<[Value]>,
    S: AsRef<[SuspensionSlot<C, V>]>,
    R: Reader,
    B: AsRef<[u8]>,
    C: Copy,
{
    let bounds = code.bounds(function).ok_or(SnapshotError::Invalid)?;
    let count = if let Some(id) = function {
        code.function(id).ok_or(SnapshotError::Invalid)?.registers
    } else {
        code.layout().registers
    };
    if usize::try_from(count).ok() != Some(saved.registers.len()) {
        return Err(SnapshotError::Invalid);
    }
    let region = Region {
        code,
        pcs: bounds.start.0..bounds.end.0,
        count,
    };
    let mut first = count;
    for pc in region.pcs.clone() {
        input.check()?;
        if let Some(producer) = region.access(pc)? {
            first = first.min(producer.first().0);
        }
    }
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
                // Neither token can be copied to any other register by
                // verified code. In particular, an enumerator mutates on next.
                let to = usize::try_from(ordinal).map_err(|_| SnapshotError::Invalid)?;
                distinct(
                    input,
                    saved.registers.get(..to).ok_or(SnapshotError::Invalid)?,
                    value,
                )?;
                for frame in 0..earlier.len() {
                    input.check()?;
                    distinct(
                        input,
                        earlier.entry(frame).map_err(Fault::widen)?.registers,
                        value,
                    )?;
                }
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
        region.check(input, Register(ordinal), slot)?;
    }
    Ok(public)
}

fn distinct<H, R>(
    input: &mut Decoder<'_, H, R>,
    values: &[Value],
    token: Value,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    for &value in values {
        input.check()?;
        if value == token {
            return Err(SnapshotError::Invalid);
        }
    }
    Ok(())
}
