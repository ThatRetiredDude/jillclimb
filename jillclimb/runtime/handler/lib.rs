//! Exception regions in a single guest frame.
#![no_std]

use core::ops::Range;

use jillclimb_bytecode::{Instruction, Program, Register, Target};
use jillclimb_policy::{Budget, Cancellation, Resource, Stop};

/// Destination for a *guest* throw. Terminal faults bypass all handlers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handler {
    pub target: Target,
    pub dst: Register,
    /// Number of lexical scopes to retain above the current frame's base.
    pub scopes: u32,
}

impl Handler {
    /// Locate the innermost region enclosing the faulting instruction.
    /// On unwinding a callee, use the caller's call site as `at`.
    pub fn find<B>(
        cancel: &impl Cancellation,
        budget: &mut Budget,
        program: &Program<B>,
        bounds: Range<Target>,
        at: Target,
    ) -> Result<Option<Self>, Stop>
    where
        B: AsRef<[u8]>,
    {
        budget.poll(cancel)?;
        let start = bounds.start.0;
        let end = bounds.end.0;
        if at.0 < start || at.0 >= end || end > program.layout().instructions {
            return Err(Stop::InvalidState);
        }
        if !program.may_have_handler(at) {
            return Ok(None);
        }
        for index in (start..at.0).rev() {
            budget.spend(cancel, Resource::Fuel, 1)?;
            let instruction = program
                .instruction(Target(index))
                .ok_or(Stop::InvalidState)?;
            if let Instruction::Handler {
                target,
                dst,
                scopes,
            } = instruction
            {
                if target.0 <= index || target.0 >= end || scopes > index.saturating_sub(start) {
                    return Err(Stop::InvalidState);
                }
                // Throwing in a catch or finally body never re-enters it.
                if at.0 < target.0 {
                    return Ok(Some(Self {
                        target,
                        dst,
                        scopes,
                    }));
                }
            }
        }
        Ok(None)
    }
}
