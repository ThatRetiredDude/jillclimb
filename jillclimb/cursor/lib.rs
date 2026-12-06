//! Execution position and active lexical scopes of a single guest frame.
#![no_std]
#![forbid(unsafe_code)]

use bytecode::Target;
use environment::{EnvironmentHost, EnvironmentId, Environments};
use policy::{Budget, Fault, Resource};

/// Suspended callers retain the position of the pending instruction so a
/// guest exception can find the same handler as a synchronous throw.
#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    pub pc: Target,
    pub base: EnvironmentId,
    pub current: EnvironmentId,
    pub depth: u32,
}

impl Cursor {
    pub const fn script() -> Self {
        Self {
            pc: Target(0),
            base: EnvironmentId::GLOBAL,
            current: EnvironmentId::GLOBAL,
            depth: 0,
        }
    }

    pub fn advance<E>(&mut self) -> Result<(), Fault<E>> {
        self.pc.0 = self.pc.0.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    pub async fn enter<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scopes: &mut Environments<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: EnvironmentHost,
    {
        let depth = self.depth.checked_add(1).ok_or(Fault::Overflow)?;
        scopes.reserve(host, budget, 1).await?;
        self.current = scopes.nest(self.current)?;
        self.depth = depth;
        Ok(())
    }

    pub fn leave<H>(&mut self, scopes: &Environments<H>) -> Result<(), Fault<H::Error>>
    where
        H: EnvironmentHost,
    {
        let depth = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        if self.current == self.base {
            return Err(Fault::InvalidState);
        }
        let outer = scopes.outer(self.current)?.ok_or(Fault::InvalidState)?;
        if (depth == 0) != (outer == self.base) {
            return Err(Fault::InvalidState);
        }
        self.current = outer;
        self.depth = depth;
        Ok(())
    }

    /// Restore the scope depth of a guest handler. Untrusted bytecode
    /// cannot select a deeper scope or exit this frame's base environment.
    pub fn unwind<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scopes: &Environments<H>,
        depth: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: EnvironmentHost,
    {
        if depth > self.depth {
            return Err(Fault::InvalidState);
        }
        let mut next = *self;
        while next.depth > depth {
            budget.charge(host, Resource::Fuel, 1)?;
            next.leave(scopes)?;
        }
        *self = next;
        Ok(())
    }
}
