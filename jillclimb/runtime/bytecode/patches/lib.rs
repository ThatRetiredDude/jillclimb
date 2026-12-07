//! Pending instructions for the bytecode writer and synchronous lowering pass.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_records::{Condition, Instruction, Register, Target};

/// Internal to the compiler. Its private scratch frames carry sites within
/// one synchronous pass, while the public writer also borrows a session key.
pub trait PendingWrites {
    type Error;

    fn reserve(&mut self, forward: Forward) -> Result<NonZeroU32, Self::Error>;
    fn resolve(&mut self, site: Site, forward: Forward, to: Target) -> Result<(), Self::Error>;
}

/// An instruction whose control-flow destination has yet to be supplied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Forward {
    Jump,
    Branch { test: Register, when: Condition },
    Handler { dst: Register, scopes: u32 },
    Yield { dst: Register, src: Register },
    YieldResult { dst: Register, src: Register },
}

impl Forward {
    pub const fn to(self, target: Target) -> Instruction {
        match self {
            Self::Jump => Instruction::Jump { target },
            Self::Branch { test, when } => Instruction::Branch { test, when, target },
            Self::Handler { dst, scopes } => Instruction::Handler {
                dst,
                scopes,
                target,
            },
            Self::Yield { dst, src } => Instruction::Yield {
                dst,
                src,
                returned: target,
            },
            Self::YieldResult { dst, src } => Instruction::YieldResult {
                dst,
                src,
                returned: target,
            },
        }
    }
}

/// A one-based position keeps an optional compiler site four bytes wide.
/// Clients can obtain a site only by successfully reserving an instruction.
#[derive(Clone, Copy, Debug)]
pub struct Site(NonZeroU32);

impl Site {
    pub fn open<B>(builder: &mut B, edge: Forward) -> Result<Self, B::Error>
    where
        B: PendingWrites,
    {
        builder.reserve(edge).map(Self)
    }

    pub const fn target(self) -> Target {
        Target(self.0.get().saturating_sub(1))
    }
}
