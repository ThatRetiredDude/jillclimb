//! Execution position and active lexical scopes of a single guest frame.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{FunctionId, Register, Target};
use jillclimb_environment::{
    EnvironmentAccess, EnvironmentArena, EnvironmentId, Environments, ScopeBuffer, ScopeKind,
};
use jillclimb_jobs::AwaitOutput;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_value::{CodeId, ObjectId, RealmId, Value};

/// Suspended callers retain the position of the pending instruction so a
/// guest exception can find the same handler as a synchronous throw.
#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    pub pc: Target,
    pub base: EnvironmentId,
    pub current: EnvironmentId,
    /// Variable environment inherited by a direct, non-strict eval.
    pub variable_scope: EnvironmentId,
    pub depth: u32,
    /// Absent until the current top-level program is retained by the realm.
    pub code: Option<CodeId>,
    /// Trusted adapters forward the active script even through a tail call.
    pub origin: Origin,
    pub function: Option<FunctionId>,
    pub callee: Option<ObjectId>,
    pub returns: FrameReturn,
}

impl Cursor {
    pub const fn script() -> Self {
        Self {
            pc: Target(0),
            base: EnvironmentId::GLOBAL,
            current: EnvironmentId::GLOBAL,
            variable_scope: EnvironmentId::GLOBAL,
            depth: 0,
            code: None,
            origin: Origin::Defining,
            function: None,
            callee: None,
            returns: FrameReturn::Ordinary(None),
        }
    }

    /// Complete an ordinary return, including [[Construct]] after its body.
    /// The caller must pop this frame before raising a constructor error.
    pub fn returned<B, E>(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scopes: &EnvironmentArena<B, E>,
        value: Value,
    ) -> Result<Result<Value, ConstructError>, Fault<E>>
    where
        B: ScopeBuffer,
    {
        let FrameReturn::Construct(receiver, _) = self.returns else {
            return Ok(Ok(value));
        };
        if matches!(value, Value::Object(_)) {
            return Ok(Ok(value));
        }
        if let Receiver::Base(object) = receiver {
            return Ok(Ok(Value::Object(object)));
        }
        if value != Value::Undefined {
            return Ok(Err(ConstructError::Primitive));
        }
        let binding = scopes
            .this(host, budget, self.base)?
            .ok_or(Fault::InvalidState)?;
        if binding.callee != self.callee || binding.new_target.is_none() {
            return Err(Fault::InvalidState);
        }
        if let Some(value) = binding.receiver() {
            if !matches!(value, Value::Object(_)) {
                return Err(Fault::InvalidState);
            }
            Ok(Ok(value))
        } else {
            Ok(Err(ConstructError::Uninitialized))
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
        block: Block,
    ) -> Result<(), Fault<H::EnvironmentError>>
    where
        H: Cancellation + EnvironmentAccess,
    {
        let depth = self.depth.checked_add(1).ok_or(Fault::Overflow)?;
        pin!(scopes.reserve(host, budget, 1)).await?;
        self.current = match block {
            Block::Lexical => scopes.nest_checked(host, budget, self.current)?,
            Block::Catch => scopes.nest_catch(host, budget, self.current)?,
        };
        self.depth = depth;
        Ok(())
    }

    /// Check the parameter scope shared by arguments and body instantiation.
    /// Only sloppy parameter expressions need a lexical child of the base.
    pub fn check_parameters<B, E>(
        &self,
        scopes: &EnvironmentArena<B, E>,
        nested: bool,
    ) -> Result<(), Fault<E>>
    where
        B: ScopeBuffer,
    {
        if self.function.is_none()
            || scopes.is_global(self.base)?
            || self.variable_scope != self.base
        {
            return Err(Fault::InvalidState);
        }
        let valid = if nested {
            self.depth == 1
                && scopes.outer(self.current)? == Some(self.base)
                && matches!(scopes.kind(self.current)?, ScopeKind::Lexical)
        } else {
            self.depth == 0 && self.current == self.base
        };
        if !valid {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Switch from parameter initialization to body variable declaration.
    pub async fn enter_body<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scopes: &mut Environments<H>,
        strict: bool,
        parameter_expressions: bool,
    ) -> Result<(), Fault<H::EnvironmentError>>
    where
        H: Cancellation + EnvironmentAccess,
    {
        self.check_parameters(scopes, parameter_expressions && !strict)?;
        budget.poll(host).map_err(Stop::fault)?;
        if parameter_expressions {
            pin!(self.enter(host, budget, scopes, Block::Lexical)).await?;
            self.variable_scope = self.current;
        }
        Ok(())
    }

    pub fn leave<B, E>(&mut self, scopes: &EnvironmentArena<B, E>) -> Result<(), Fault<E>>
    where
        B: ScopeBuffer,
    {
        let depth = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        if self.current == self.base {
            return Err(Fault::InvalidState);
        }
        let outer = scopes.outer(self.current)?.ok_or(Fault::InvalidState)?;
        if (depth == 0) != (outer == self.base) {
            return Err(Fault::InvalidState);
        }
        if self.current == self.variable_scope {
            self.variable_scope = self.base;
        }
        self.current = outer;
        self.depth = depth;
        Ok(())
    }

    /// Restore the scope depth of a guest handler. Untrusted bytecode
    /// cannot select a deeper scope or exit this frame's base environment.
    pub fn unwind<B, E>(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scopes: &EnvironmentArena<B, E>,
        depth: u32,
    ) -> Result<(), Fault<E>>
    where
        B: ScopeBuffer,
    {
        if depth > self.depth {
            return Err(Fault::InvalidState);
        }
        let mut next = *self;
        while next.depth > depth {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            next.leave(scopes)?;
        }
        budget.poll(host).map_err(Stop::fault)?;
        *self = next;
        Ok(())
    }
}

/// Declarative scopes that can be entered inside a frame.
#[derive(Clone, Copy, Debug)]
pub enum Block {
    Lexical,
    Catch,
}

/// How this frame completes. Only a running synchronous generator has a
/// resuming realm. Parked generators cannot retain a caller's register.
#[derive(Clone, Copy, Debug)]
pub enum FrameReturn {
    Ordinary(Option<Register>),
    Construct(Receiver, Option<Register>),
    Async(AsyncBody),
    SuspendedGenerator(ObjectId),
    Generator(GeneratorCaller),
    AsyncGenerator(ObjectId),
}

impl FrameReturn {
    pub const fn generator(self) -> Option<ObjectId> {
        match self {
            Self::SuspendedGenerator(owner)
            | Self::Generator(GeneratorCaller { owner, .. })
            | Self::AsyncGenerator(owner) => Some(owner),
            Self::Ordinary(_) | Self::Construct(..) | Self::Async(_) => None,
        }
    }
}

/// Completion runs in the resuming method's realm, which can differ from
/// both the generator's realm and that of the method's caller.
#[derive(Clone, Copy, Debug)]
pub struct GeneratorCaller {
    pub owner: ObjectId,
    pub resumer: RealmId,
    pub destination: Option<Register>,
}

/// Only the initial call returns the promise. After suspension each
/// reaction returns undefined and keeps the original resolving functions.
#[derive(Clone, Copy, Debug)]
pub struct AsyncBody {
    pub caller: Option<AsyncCaller>,
    pub callbacks: AwaitOutput,
}

#[derive(Clone, Copy, Debug)]
pub struct AsyncCaller {
    pub promise: ObjectId,
    pub destination: Option<Register>,
}

/// Reasons to reject a derived return after restoring the caller's realm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstructError {
    Primitive,
    Uninitialized,
}

/// A derived constructor's receiver lives in its function binding so
/// captured arrows and direct eval observe a successful super call.
#[derive(Clone, Copy, Debug)]
pub enum Receiver {
    Base(ObjectId),
    Derived,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Defining,
    Adapter { replaced: Option<CodeId> },
}
