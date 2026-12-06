//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]
#![forbid(unsafe_code)]

use core::cell::Cell;
use core::error::Error;
use core::fmt;
use core::future::Future;

use bytecode::{Condition, Constant, Goal, Instruction, Program, Register, Target};
use environment::{EnvironmentHost, EnvironmentId, Environments};
use heap::{Heap, HeapHost};
use operators::{binary, to_boolean, unary};
use policy::{Budget, Fault, Limit, Policy, Resource};
use value::{StringId, Value};

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime: HeapHost + EnvironmentHost {
    type Lock<T>: Lock<T>;
    type Registers: AsRef<[Value]> + AsMut<[Value]>;

    /// Provide exactly `slots` initialized registers. Both views must expose
    /// the same exclusive storage. Dropping it releases the reservation.
    fn registers(&self, slots: usize)
    -> impl Future<Output = Result<Self::Registers, Self::Error>>;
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
    state: H::Lock<State<H>>,
}

impl<'h, H: Runtime> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self {
            host,
            state: H::Lock::occupied(State {
                budget: Budget::new(policy),
                heap: None,
                environments: Environments::new(),
            }),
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
        let mut frame = budget.reserve(host, Resource::Frames, 1)?;
        let mut code = frame.reserve(host, Resource::MemoryBytes, program.byte_len())?;
        code.charge(host, Resource::Fuel, count)?;
        let (mut storage, mut memory) = code.storage(host, count, || host.registers(count)).await?;
        let slots = storage.as_mut();
        if slots.len() != count {
            return Err(Fault::Capacity.into());
        }
        for slot in slots.iter_mut() {
            memory.check(host)?;
            *slot = Value::Undefined;
        }
        let mut cursor = Target(0);
        let mut scope = EnvironmentId::GLOBAL;
        loop {
            memory.charge(host, Resource::Fuel, 1)?;
            let instruction = program.instruction(cursor).ok_or(Fault::InvalidState)?;
            cursor.0 = cursor.0.checked_add(1).ok_or(Fault::Overflow)?;
            let (dst, value) = match instruction {
                Instruction::EnterScope => {
                    environments.reserve(host, &mut memory, 1).await?;
                    scope = environments.nest(scope)?;
                    continue;
                }
                Instruction::LeaveScope => {
                    scope = environments.outer(scope)?.ok_or(Fault::InvalidState)?;
                    continue;
                }
                // TODO(anp) Dispatch declarations and reads with the global object.
                Instruction::Declare { .. }
                | Instruction::Initialize { .. }
                | Instruction::LoadName { .. }
                | Instruction::StoreName { .. }
                | Instruction::TypeofName { .. }
                | Instruction::CloneScope => {
                    return Err(Fault::Unsupported.into());
                }
                Instruction::Move { dst, src } => (dst, read(slots, src)?),
                Instruction::Jump { target } => {
                    cursor = target;
                    continue;
                }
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
                        cursor = target;
                    }
                    continue;
                }
                Instruction::Throw { src } => {
                    return Err(ExecutionError::Exception(read(slots, src)?));
                }
                Instruction::LoadConstant { dst, constant } => {
                    let value = match program.constant(constant).ok_or(Fault::InvalidState)? {
                        Constant::Undefined => Value::Undefined,
                        Constant::Null => Value::Null,
                        Constant::Boolean(value) => Value::Boolean(value),
                        Constant::Number(value) => Value::Number(value),
                        Constant::String(text) => {
                            let units = program.text(text).ok_or(Fault::InvalidState)?;
                            let heap = heap.get_or_insert_with(Heap::new);
                            let len = units.len();
                            heap.reserve(host, &mut memory, 1, len).await?;
                            Value::String(heap.create_string(
                                host,
                                &mut memory,
                                len,
                                |_, dest, budget| {
                                    for (slot, unit) in dest.iter_mut().zip(units) {
                                        budget.charge(host, Resource::Fuel, 1)?;
                                        *slot = unit;
                                    }
                                    Ok(len)
                                },
                            )?)
                        }
                        _ => return Err(Fault::Unsupported.into()),
                    };
                    (dst, value)
                }
                Instruction::Unary { dst, op, src } => (dst, unary(op, read(slots, src)?)?),
                Instruction::Binary {
                    dst,
                    op,
                    left,
                    right,
                } => (dst, binary(op, read(slots, left)?, read(slots, right)?)?),
                Instruction::Return { src } => return Ok(read(slots, src)?),
                _ => return Err(Fault::InvalidState.into()),
            };
            let index = usize::try_from(dst.0).map_err(|_| Fault::Overflow)?;
            *slots.get_mut(index).ok_or(Fault::InvalidState)? = value;
        }
    }
}

struct State<H: Runtime> {
    budget: Budget,
    heap: Option<Heap<H>>,
    environments: Environments<H>,
}

struct Lease<'a, T, L: Lock<T>> {
    owned: Option<T>,
    lock: &'a L,
}

impl<'a, T, L: Lock<T>> Lease<'a, T, L> {
    fn new(lock: &'a L) -> Option<Self> {
        Some(Self {
            owned: Some(lock.acquire()?),
            lock,
        })
    }
}

impl<T, L: Lock<T>> Drop for Lease<'_, T, L> {
    fn drop(&mut self) {
        if let Some(value) = self.owned.take() {
            self.lock.release(value);
        }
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
