//! Match a guest suspension to an instruction in retained, verified code.
#![no_std]

use jillclimb_bytecode::{Goal, Instruction, Register, Target};
use jillclimb_cursor::{Cursor, FrameReturn};
use jillclimb_heap::{GeneratorState, Heap, HeapHost, ObjectKind};
use jillclimb_policy::Fault;
use jillclimb_programs::{ProgramHost, Programs};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Site {
    Start {
        asynchronous: bool,
    },
    AsyncYield {
        dst: Register,
        src: Register,
        returned: Target,
    },
    Yield {
        dst: Register,
        src: YieldSource,
        returned: Target,
    },
    Await {
        generator: bool,
        dst: Register,
    },
}

impl Site {
    /// An executing async generator can await in its body, or at a
    /// yield while unwrapping the first queued return request.
    pub const fn generator_await(self, returning: bool) -> Option<(Register, Option<Target>)> {
        if let Self::Await {
            generator: true,
            dst,
        } = self
        {
            Some((dst, None))
        } else if let Self::AsyncYield { dst, returned, .. } = self
            && returning
        {
            Some((dst, Some(returned)))
        } else {
            None
        }
    }

    /// Resolve a synchronous continuation only at the instruction matching
    /// the owner's suspended state. Restore and live resumption use this rule.
    pub const fn sync_resume(self, state: SuspendedAt) -> Option<SyncResume> {
        match (self, state) {
            (
                Self::Start {
                    asynchronous: false,
                },
                SuspendedAt::Start,
            ) => Some(SyncResume::Start),
            (Self::Yield { dst, returned, .. }, SuspendedAt::Yield) => {
                Some(SyncResume::Yield { dst, returned })
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuspendedAt {
    Start,
    Yield,
}

/// `GeneratorValidate` rejects a running receiver. Only a suspended
/// receiver has an instruction to resume or a parked frame to discard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncReceiver {
    Completed,
    Suspended(SuspendedAt),
}

impl SyncReceiver {
    pub const fn from_state(state: GeneratorState) -> Option<Self> {
        match state {
            GeneratorState::SuspendedStart => Some(Self::Suspended(SuspendedAt::Start)),
            GeneratorState::SuspendedYield => Some(Self::Suspended(SuspendedAt::Yield)),
            GeneratorState::Completed => Some(Self::Completed),
            GeneratorState::Executing => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncResume {
    Start,
    Yield { dst: Register, returned: Target },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YieldSource {
    Value(Register),
    IteratorResult(Register),
}

/// Check the callee, function region and window before deriving the
/// continuation. The caller checks ownership, state and lexical scopes.
pub fn site<H>(
    heap: &Heap<H>,
    programs: &Programs<H>,
    cursor: Cursor,
    registers: usize,
) -> Result<Site, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    let code = cursor.code.ok_or(Fault::InvalidState)?;
    let table = programs.borrowed(code)?;
    let bounds = table.bounds(cursor.function).ok_or(Fault::InvalidState)?;
    if matches!(cursor.returns, FrameReturn::Construct(..))
        || cursor.pc.0 < bounds.start.0
        || cursor.pc.0 >= bounds.end.0
    {
        return Err(Fault::InvalidState);
    }
    let (window, asynchronous, generator) = match (cursor.function, cursor.callee) {
        (Some(id), Some(callee)) => {
            let ObjectKind::Function {
                program, function, ..
            } = heap.kind(callee)?
            else {
                return Err(Fault::InvalidState);
            };
            if code.0 != program || id.0 != function {
                return Err(Fault::InvalidState);
            }
            let meta = table.function(id).ok_or(Fault::InvalidState)?;
            (
                meta.registers,
                meta.kind.is_async(),
                meta.kind.is_generator(),
            )
        }
        (None, None)
            if table.options().goal == Goal::Module
                && matches!(cursor.returns, FrameReturn::Async(_))
                && cursor.variable_scope == cursor.base =>
        {
            (table.layout().registers, true, false)
        }
        _ => return Err(Fault::InvalidState),
    };
    if usize::try_from(window).ok() != Some(registers) {
        return Err(Fault::InvalidState);
    }
    let instruction = table.instruction(cursor.pc).ok_or(Fault::InvalidState)?;
    if let Instruction::Await { dst, .. } = instruction
        && asynchronous
    {
        return Ok(Site::Await { generator, dst });
    }
    if !generator {
        return Err(Fault::InvalidState);
    }
    if matches!(instruction, Instruction::GeneratorStart) {
        return Ok(Site::Start { asynchronous });
    }
    let (dst, src, returned) = if let Instruction::Yield { dst, src, returned } = instruction {
        if asynchronous {
            return Ok(Site::AsyncYield { dst, src, returned });
        }
        (dst, YieldSource::Value(src), returned)
    } else if let Instruction::YieldResult { dst, src, returned } = instruction
        && !asynchronous
    {
        (dst, YieldSource::IteratorResult(src), returned)
    } else {
        return Err(Fault::InvalidState);
    };
    Ok(Site::Yield { dst, src, returned })
}
