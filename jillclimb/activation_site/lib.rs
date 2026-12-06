//! Match a guest suspension to an instruction in retained, verified code.
#![no_std]
#![forbid(unsafe_code)]

use bytecode::{Instruction, Register, Target};
use cursor::Cursor;
use heap::{GeneratorState, Heap, HeapHost, ObjectKind};
use policy::Fault;
use programs::{ProgramHost, Programs};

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
    pub const fn sync_state(self) -> Option<GeneratorState> {
        match self {
            Self::Start {
                asynchronous: false,
            } => Some(GeneratorState::SuspendedStart),
            Self::Yield {
                asynchronous: false,
                ..
            } => Some(GeneratorState::SuspendedYield),
            Self::Start { asynchronous: true }
            | Self::Yield {
                asynchronous: true, ..
            }
            | Self::Await { .. } => None,
        }
    }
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
    let callee = cursor.callee.ok_or(Fault::InvalidState)?;
    let ObjectKind::Function {
        program, function, ..
    } = heap.kind(callee)?
    else {
        return Err(Fault::InvalidState);
    };
    let code = cursor.code.ok_or(Fault::InvalidState)?;
    let id = cursor.function.ok_or(Fault::InvalidState)?;
    let table = programs.get(code).ok_or(Fault::InvalidState)?;
    let meta = table.function(id).ok_or(Fault::InvalidState)?;
    let bounds = table.bounds(Some(id)).ok_or(Fault::InvalidState)?;
    if cursor.construct.is_some()
        || code.0 != program
        || id.0 != function
        || usize::try_from(meta.registers).ok() != Some(registers)
        || cursor.pc.0 < bounds.start.0
        || cursor.pc.0 >= bounds.end.0
    {
        return Err(Fault::InvalidState);
    }
    let asynchronous = meta.kind.is_async();
    let generator = meta.kind.is_generator();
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
