//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]
#![forbid(unsafe_code)]

use core::cell::Cell;
use core::error::Error;
use core::fmt;

use bytecode::{Condition, Constant, Goal, Instruction, Program, Register, Target};
use cursor::Cursor;
use environment::{EnvironmentHost, Environments};
use frames::{Arguments, FrameHost, Stack, View};
use handler::Handler;
use heap::{Heap, HeapHost};
use operators::{binary, to_boolean, unary};
use policy::{Budget, Fault, Limit, Policy, Resource};
use value::{StringId, Value};

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime: HeapHost + EnvironmentHost + FrameHost<Cursor> {
    type Lock<T>: Lock<T>;
}

/// An initially occupied slot. Both operations must be atomic with respect
/// to each other. The interpreter owns the state while the slot is vacant,
/// including during suspension. No lock guard lives across an await.
pub trait Lock<T> {
    fn occupied(value: T) -> Self;
    fn acquire(&self) -> Option<T>;
    fn release(&self, value: T);
}

impl<T> Lock<T> for Cell<Option<T>> {
    fn occupied(value: T) -> Self {
        Self::new(Some(value))
    }

    fn acquire(&self) -> Option<T> {
        self.take()
    }

    fn release(&self, value: T) {
        self.set(Some(value));
    }
}

/// One isolated guest instance. Cumulative execution charges survive calls.
pub struct Realm<'h, H: Runtime> {
    host: &'h H,
    state: H::Lock<Option<State<H>>>,
}

impl<'h, H: Runtime> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self {
            host,
            state: H::Lock::occupied(Some(State {
                budget: Budget::new(policy),
                heap: None,
                environments: Environments::new(),
            })),
        }
    }

    /// Inspect UTF-16 code units, including unpaired surrogates. The handle
    /// must originate in this realm. Execution stays excluded during the read.
    pub fn with_string<T>(
        &self,
        id: StringId,
        read: impl FnOnce(&[u16]) -> T,
    ) -> Result<T, ExecutionError<H::Error>> {
        let lease = Lease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let state = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        Ok(read(heap.string(id)?))
    }

    /// Run verified instructions without consuming or reparsing the program.
    /// Concurrent or recursive calls on this realm fail immediately.
    pub async fn execute<B>(&self, program: &Program<B>) -> Result<Value, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let mut lease = Lease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let State {
            budget,
            heap,
            environments,
        } = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        budget.check(host)?;
        for (resource, size) in [
            (Resource::SourceBytes, program.source_len()),
            (Resource::BytecodeBytes, program.byte_len()),
        ] {
            if let Limit::Finite(max) = budget.policy().limit(resource)
                && size > max
            {
                return Err(Fault::Exhausted(resource).into());
            }
        }
        // TODO(anp) Link modules before executing their bodies.
        if program.options().goal == Goal::Module {
            return Err(Fault::Unsupported.into());
        }

        let count = usize::try_from(program.layout().registers).map_err(|_| Fault::Overflow)?;
        let mut code = budget.reserve(host, Resource::MemoryBytes, program.byte_len())?;
        let mut stack = Stack::new(&mut code);
        stack
            .push(host, Cursor::script(), count, Arguments::Values(&[]))
            .await?;
        loop {
            let View {
                budget,
                context,
                registers: slots,
                ..
            } = stack.top()?;
            budget.charge(host, Resource::Fuel, 1)?;
            let instruction = program.instruction(context.pc).ok_or(Fault::InvalidState)?;
            let step = match instruction {
                Instruction::EnterScope => {
                    context.enter(host, budget, environments).await?;
                    lease.dirty = true;
                    Step::Next
                }
                Instruction::LeaveScope => {
                    context.leave(environments)?;
                    Step::Next
                }
                Instruction::Handler { .. } => Step::Next,
                // TODO(anp) Dispatch object operations and bindings with the global object.
                Instruction::NewObject { .. }
                | Instruction::NewArray { .. }
                | Instruction::GetProperty { .. }
                | Instruction::SetProperty { .. }
                | Instruction::DefineProperty { .. }
                | Instruction::Call { .. }
                | Instruction::Construct { .. }
                | Instruction::Declare { .. }
                | Instruction::Initialize { .. }
                | Instruction::LoadName { .. }
                | Instruction::StoreName { .. }
                | Instruction::TypeofName { .. }
                | Instruction::CloneScope => {
                    return Err(Fault::Unsupported.into());
                }
                Instruction::Move { dst, src } => Step::Write(dst, read(slots, src)?),
                Instruction::Jump { target } => Step::Jump(target),
                Instruction::Branch { test, when, target } => {
                    let value = read(slots, test)?;
                    let nullish = matches!(value, Value::Undefined | Value::Null);
                    let taken = match when {
                        Condition::Truthy => to_boolean(value)?,
                        Condition::Falsy => !to_boolean(value)?,
                        Condition::Nullish => nullish,
                        Condition::NotNullish => !nullish,
                        _ => return Err(Fault::Unsupported.into()),
                    };
                    if taken {
                        Step::Jump(target)
                    } else {
                        Step::Next
                    }
                }
                Instruction::Throw { src } => Step::Throw(read(slots, src)?),
                Instruction::LoadConstant { dst, constant } => {
                    let value = match program.constant(constant).ok_or(Fault::InvalidState)? {
                        Constant::Undefined => Value::Undefined,
                        Constant::Null => Value::Null,
                        Constant::Boolean(value) => Value::Boolean(value),
                        Constant::Number(value) => Value::Number(value),
                        Constant::String(text) => {
                            let heap = heap.get_or_insert_with(Heap::new);
                            let id =
                                lexical::intern_text(host, budget, heap, program, text).await?;
                            lease.dirty = true;
                            Value::String(id)
                        }
                        _ => return Err(Fault::Unsupported.into()),
                    };
                    Step::Write(dst, value)
                }
                Instruction::Unary { dst, op, src } => {
                    Step::Write(dst, unary(op, read(slots, src)?)?)
                }
                Instruction::Binary {
                    dst,
                    op,
                    left,
                    right,
                } => Step::Write(dst, binary(op, read(slots, left)?, read(slots, right)?)?),
                Instruction::Return { src } => Step::Return(read(slots, src)?),
                _ => return Err(Fault::InvalidState.into()),
            };
            match step {
                Step::Next => context.advance()?,
                Step::Write(dst, value) => {
                    write(slots, dst, value)?;
                    context.advance()?;
                }
                Step::Jump(target) => context.pc = target,
                Step::Throw(value) => {
                    let bounds = Target(0)..Target(program.layout().instructions);
                    let Some(handler) = Handler::find(host, budget, program, bounds, context.pc)?
                    else {
                        budget.check(host)?;
                        lease.dirty = false;
                        return Err(ExecutionError::Exception(value));
                    };
                    context.unwind(host, budget, environments, handler.scopes)?;
                    write(slots, handler.dst, value)?;
                    context.pc = handler.target;
                }
                Step::Return(value) => {
                    budget.check(host)?;
                    lease.dirty = false;
                    return Ok(value);
                }
            }
        }
    }
}

enum Step {
    Next,
    Write(Register, Value),
    Jump(Target),
    Throw(Value),
    Return(Value),
}

struct State<H: Runtime> {
    budget: Budget,
    heap: Option<Heap<H>>,
    environments: Environments<H>,
}

struct Lease<'a, T, L: Lock<Option<T>>> {
    // Only normal guest completion or a guest throw may expose mutations.
    // Dropping a dirty execution releases the state and retires its realm.
    owned: Option<T>,
    dirty: bool,
    lock: &'a L,
}

impl<'a, T, L: Lock<Option<T>>> Lease<'a, T, L> {
    fn new(lock: &'a L) -> Option<Self> {
        Some(Self {
            owned: lock.acquire()?,
            dirty: false,
            lock,
        })
    }
}

impl<T, L: Lock<Option<T>>> Drop for Lease<'_, T, L> {
    fn drop(&mut self) {
        if self.dirty {
            self.owned = None;
        }
        self.lock.release(self.owned.take());
    }
}

#[derive(Debug)]
pub enum ExecutionError<E> {
    Busy,
    Exception(Value),
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for ExecutionError<E> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E: fmt::Display> fmt::Display for ExecutionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("realm already in use"),
            Self::Exception(_) => f.write_str("uncaught JavaScript exception"),
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for ExecutionError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy | Self::Exception(_) => None,
        }
    }
}

fn read<E>(registers: &[Value], src: Register) -> Result<Value, Fault<E>> {
    let index = usize::try_from(src.0).map_err(|_| Fault::Overflow)?;
    registers.get(index).copied().ok_or(Fault::InvalidState)
}

fn write<E>(registers: &mut [Value], dst: Register, value: Value) -> Result<(), Fault<E>> {
    let index = usize::try_from(dst.0).map_err(|_| Fault::Overflow)?;
    *registers.get_mut(index).ok_or(Fault::InvalidState)? = value;
    Ok(())
}
