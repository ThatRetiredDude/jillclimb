//! Match a guest suspension to an instruction in retained, verified code.
#![no_std]

use jillclimb_bytecode::{Goal, Instruction, Register, Target};
use jillclimb_cursor::Cursor;
use jillclimb_heap::{GeneratorState, Heap, HeapHost, ObjectKind};
use jillclimb_policy::Fault;
use jillclimb_programs::{ProgramHost, Programs};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Site {
    Start {
        asynchronous: bool,
    },
    Yield {
        asynchronous: bool,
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
        } else if let Self::Yield {
            asynchronous: true,
            dst,
            returned,
            ..
        } = self
            && returning
        {
            Some((dst, Some(returned)))
        } else {
            None
        }
    }

    /// Resolve a synchronous continuation only at the instruction matching
    /// the owner's suspended state. Restore and live resumption use this rule.
    pub const fn sync_resume(self, state: GeneratorState) -> Option<SyncResume> {
        match (self, state) {
            (
                Self::Start {
                    asynchronous: false,
                },
                GeneratorState::SuspendedStart,
            ) => Some(SyncResume::Start),
            (
                Self::Yield {
                    asynchronous: false,
                    dst,
                    returned,
                    ..
                },
                GeneratorState::SuspendedYield,
            ) => Some(SyncResume::Yield { dst, returned }),
            _ => None,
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
    if cursor.construct.is_some() || cursor.pc.0 < bounds.start.0 || cursor.pc.0 >= bounds.end.0 {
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
                && cursor.generator.is_none()
                && cursor.async_body.is_some()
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
        (dst, YieldSource::Value(src), returned)
    } else if let Instruction::YieldResult { dst, src, returned } = instruction
        && !asynchronous
    {
        (dst, YieldSource::IteratorResult(src), returned)
    } else {
        return Err(Fault::InvalidState);
    };
    Ok(Site::Yield {
        asynchronous,
        dst,
        src,
        returned,
    })
}
