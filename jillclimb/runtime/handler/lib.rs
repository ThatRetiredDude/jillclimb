//! Exception regions in a single guest frame.
#![no_std]

use core::ops::Range;

use jillclimb_bytecode::{FunctionId, Instruction, Program, Register, Target};
use jillclimb_policy::{Budget, Cancellation, Resource, Stop};

/// Destination for a *guest* throw. Terminal faults bypass all handlers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handler {
    pub target: Target,
    pub dst: Register,
    /// Number of lexical scopes to retain above the current frame's base.
    pub scopes: u32,
}

/// An instruction in one verified program body. Keep the bounds and the
/// program together so a caller cannot narrow the search to skip a handler,
/// or apply another frame's bounds to this image.
pub struct FrameSite<'a> {
    program: &'a Program<&'a [u8]>,
    bounds: Range<Target>,
    at: Target,
}

impl<'a> FrameSite<'a> {
    pub fn new(
        program: &'a Program<&'a [u8]>,
        function: Option<FunctionId>,
        at: Target,
    ) -> Result<Self, Stop> {
        let bounds = program.bounds(function).ok_or(Stop::InvalidState)?;
        if at.0 < bounds.start.0
            || at.0 >= bounds.end.0
            || bounds.end.0 > program.layout().instructions
        {
            return Err(Stop::InvalidState);
        }
        Ok(Self {
            program,
            bounds,
            at,
        })
    }

    /// Exclusive end of the body, including its catch and finally regions.
    pub const fn end(&self) -> Target {
        self.bounds.end
    }

    /// Locate the innermost region enclosing the faulting instruction.
    /// On unwinding a callee, use the caller's call site.
    pub fn handler(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<Option<Handler>, Stop> {
        budget.poll(cancel)?;
        let start = self.bounds.start.0;
        let end = self.end().0;
        let at = self.at;
        let program = self.program;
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
                    return Ok(Some(Handler {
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
