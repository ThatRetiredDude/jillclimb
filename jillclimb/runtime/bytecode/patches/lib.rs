//! Checked writes shared by the bytecode builder and synchronous lowering passes.
#![no_std]

use core::convert::Infallible;
use core::num::NonZeroU32;

use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{
    Condition, Constant, ConstantId, Function, FunctionId, Instruction, Limbs, ModuleEntry,
    ModuleEntryId, Register, Target,
};

/// Writing a record into reserved storage can reject the current view or
/// encoding. Only a caller-supplied limb writer can return a host error.
pub trait RecordWrites {
    type Host;

    fn write_unit(&mut self, unit: u16) -> Result<(), Fault<Infallible>>;
    fn write_limbs<E>(
        &mut self,
        host: &Self::Host,
        budget: &mut Budget,
        capacity: u32,
        write: impl FnOnce(&mut [u8], LiteralWork<'_, Self::Host>) -> Result<usize, Fault<E>>,
    ) -> Result<Limbs, Fault<E>>;
    fn write_constant(&mut self, value: Constant) -> Result<ConstantId, Fault<Infallible>>;
    fn write_module_entry(
        &mut self,
        value: ModuleEntry,
    ) -> Result<ModuleEntryId, Fault<Infallible>>;
    fn write_function(&mut self, value: Function) -> Result<FunctionId, Fault<Infallible>>;
    fn write_instruction(&mut self, instruction: Instruction) -> Result<Target, Fault<Infallible>>;
}

/// Internal to the compiler. Its private scratch frames carry sites within
/// one synchronous pass. Public patches are scoped to the issuing writer.
pub trait PendingWrites {
    type Error;

    fn reserve(&mut self, forward: Forward) -> Result<NonZeroU32, Self::Error>;
    fn resolve(&mut self, site: Site, forward: Forward, to: Target) -> Result<(), Self::Error>;
}

/// Literal encoding can spend compile work but cannot release the
/// backing of a previously published program paid by the same budget.
pub struct LiteralWork<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H: Cancellation> LiteralWork<'a, H> {
    pub const fn new(host: &'a H, budget: &'a mut Budget) -> Self {
        Self { host, budget }
    }

    pub fn step(&mut self) -> Result<(), Stop> {
        self.budget.spend(self.host, Resource::CompileWork, 1)
    }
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
