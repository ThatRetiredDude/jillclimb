//! Exception regions in a single guest frame.
#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;

use jillclimb_bytecode::{Instruction, Program, Register, Target};
use jillclimb_policy::{Budget, Fault, Host, Resource};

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
    pub fn find<H, B>(
        host: &H,
        budget: &mut Budget,
        program: &Program<B>,
        bounds: Range<Target>,
        at: Target,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        budget.check(host)?;
        let start = bounds.start.0;
        let end = bounds.end.0;
        if at.0 < start || at.0 >= end || end > program.layout().instructions {
            return Err(Fault::InvalidState);
        }
        if !program.may_have_handler(at) {
            return Ok(None);
        }
        for index in (start..at.0).rev() {
            budget.charge(host, Resource::Fuel, 1)?;
            let instruction = program
                .instruction(Target(index))
                .ok_or(Fault::InvalidState)?;
            if let Instruction::Handler {
                target,
                dst,
                scopes,
            } = instruction
            {
                if target.0 <= index || target.0 >= end || scopes > index.saturating_sub(start) {
                    return Err(Fault::InvalidState);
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
