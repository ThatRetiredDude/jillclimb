//! Asynchronous execution in an isolated realm with persistent resource accounting.
#![no_std]
#![forbid(unsafe_code)]

use core::cell::Cell;
use core::error::Error;
use core::fmt;
use core::pin::pin;

use bootstrap::Pristine;
use builtin::BuiltinHost;
use bytecode::{Goal, Program};
use call::{BuiltinStep, Call, ErrorKind};
use cursor::Cursor;
use environment::{EnvironmentHost, Environments};
use frames::{Arguments, FrameHost, Stack, View};
use handler::Handler;
use heap::{Heap, ObjectKind};
use intrinsic::{Builtin, JsonMethod};
use lexical::Bindings;
use policy::{Budget, Fault, Limit, Policy, Resource};
use value::{StringId, Value};
use vm_flow::{Step, write};
use vm_step::Action;

/// Execution services. Compiled programs never contain these capabilities.
pub trait Runtime: BuiltinHost + EnvironmentHost + FrameHost<Cursor> {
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
    template: Option<&'h Pristine<H>>,
    state: H::Lock<Option<State<H>>>,
}

impl<'h, H: Runtime> Realm<'h, H> {
    pub fn new(host: &'h H, policy: &Policy) -> Self {
        Self {
            host,
            template: None,
            state: H::Lock::occupied(Some(State {
                budget: Budget::new(policy),
                heap: None,
                environments: Environments::new(),
            })),
        }
    }

    /// Copy pristine built-ins on first use. Storage, execution charges and
    /// capabilities belong to this host and realm alone.
    pub fn from_template(host: &'h H, policy: &Policy, template: &'h Pristine<H>) -> Self {
        let mut realm = Self::new(host, policy);
        realm.template = Some(template);
        realm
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

    /// Classify an intrinsic error object by its internal slot and direct
    /// prototype. Guest-controlled names and accessors are never read.
    pub fn error_kind(&self, value: Value) -> Result<Option<ErrorKind>, ExecutionError<H::Error>> {
        let lease = Lease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let state = lease.owned.as_ref().ok_or(Fault::InvalidState)?;
        let Value::Object(id) = value else {
            return Ok(None);
        };
        let heap = state.heap.as_ref().ok_or(Fault::InvalidState)?;
        if !matches!(heap.kind(id)?, ObjectKind::Error) {
            return Ok(None);
        }
        let proto = heap.prototype(id)?;
        for kind in [
            ErrorKind::Error,
            ErrorKind::Type,
            ErrorKind::Syntax,
            ErrorKind::Range,
            ErrorKind::Reference,
            ErrorKind::Eval,
            ErrorKind::Uri,
        ] {
            if proto == Some(heap.intrinsic(kind.prototype())?) {
                return Ok(Some(kind));
            }
        }
        Ok(None)
    }

    async fn heap<'a>(
        &self,
        budget: &mut Budget,
        heap: &'a mut Option<Heap<H>>,
    ) -> Result<&'a mut Heap<H>, Fault<H::Error>> {
        if heap.is_none() {
            *heap = Some(if let Some(template) = self.template {
                pin!(template.instantiate(self.host, budget)).await?
            } else {
                pin!(bootstrap::initialize(self.host, budget)).await?
            });
        }
        heap.as_mut().ok_or(Fault::InvalidState)
    }

    /// Decode UTF-8 JSON data using the original realm intrinsic. Invalid
    /// UTF-8 and invalid JSON both produce guest syntax errors. The input is
    /// data, never JavaScript source or a call to an overridable property.
    pub async fn parse_json(&self, bytes: &[u8]) -> Result<Value, ExecutionError<H::Error>> {
        let mut lease = Lease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let host = self.host;
        state.budget.check(host)?;
        if let Limit::Finite(limit) = state.budget.policy().limit(Resource::SourceBytes)
            && bytes.len() > limit
        {
            return Err(Fault::Exhausted(Resource::SourceBytes).into());
        }
        let mut frame = state.budget.reserve(host, Resource::Frames, 1)?;
        frame.charge(host, Resource::Fuel, bytes.len())?;
        let heap = pin!(self.heap(&mut frame, &mut state.heap)).await?;
        let step = if let Ok(text) = str::from_utf8(bytes) {
            heap.reserve(host, &mut frame, 1, text.len()).await?;
            let input = Value::String(heap.intern_str(host, &mut frame, text)?);
            lease.dirty = true;
            builtin::dispatch(
                host,
                &mut frame,
                heap,
                Builtin::Json(JsonMethod::Parse),
                Call {
                    receiver: Value::Undefined,
                    new_target: None,
                    args: &[input],
                },
            )
            .await?
        } else {
            BuiltinStep::Error(ErrorKind::Syntax)
        };
        let result = match step {
            BuiltinStep::Return(value) => Ok(value),
            BuiltinStep::Throw(value) => Err(ExecutionError::Exception(value)),
            BuiltinStep::Error(kind) => {
                let value = bootstrap::guest_error(host, &mut frame, heap, kind).await?;
                lease.dirty = true;
                Err(ExecutionError::Exception(value))
            }
        };
        frame.check(host)?;
        lease.dirty = false;
        result
    }

    /// Run verified instructions without consuming or reparsing the program.
    /// Concurrent or recursive calls on this realm fail immediately.
    pub async fn execute<B>(&self, program: &Program<B>) -> Result<Value, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let mut lease = Lease::new(&self.state).ok_or(ExecutionError::Busy)?;
        let state = lease.owned.as_mut().ok_or(Fault::InvalidState)?;
        let result = pin!(self.drive(state, program, &mut lease.dirty)).await;
        if matches!(result, Ok(_) | Err(ExecutionError::Exception(_))) {
            state.budget.check(self.host)?;
            lease.dirty = false;
        }
        result
    }

    async fn drive<B>(
        &self,
        state: &mut State<H>,
        program: &Program<B>,
        dirty: &mut bool,
    ) -> Result<Value, ExecutionError<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let State {
            budget,
            heap,
            environments,
        } = state;
        let host = self.host;
        program.admit(host, budget)?;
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
            let step = match Action::select(instruction, slots, program, heap.as_ref())? {
                Action::Direct(step) => step,
                Action::Enter => {
                    pin!(context.enter(host, budget, environments)).await?;
                    *dirty = true;
                    Step::Next
                }
                Action::Clone => {
                    if context.current == context.base {
                        return Err(Fault::InvalidState.into());
                    }
                    context.current = environments
                        .clone_scope(host, budget, context.current)
                        .await?;
                    *dirty = true;
                    Step::Next
                }
                Action::Leave => {
                    context.leave(environments)?;
                    Step::Next
                }
                Action::Heap(op) => {
                    let heap = pin!(self.heap(budget, heap)).await?;
                    *dirty = true;
                    let bindings = Bindings {
                        host,
                        budget,
                        heap,
                        env: environments,
                        scope: context.current,
                    };
                    pin!(op.run(bindings, program, slots, context.pc)).await?
                }
            };
            budget.check(host)?;
            match step {
                Step::Next => context.advance()?,
                Step::Write(dst, value) => {
                    write(slots, dst, value)?;
                    context.advance()?;
                }
                Step::Jump(target) => context.pc = target,
                Step::Throw(_) | Step::Error(_) => {
                    let value = if let Step::Error(kind) = step {
                        let heap = pin!(self.heap(budget, heap)).await?;
                        let exception =
                            pin!(bootstrap::guest_error(host, budget, heap, kind)).await?;
                        *dirty = true;
                        exception
                    } else if let Step::Throw(value) = step {
                        value
                    } else {
                        return Err(Fault::InvalidState.into());
                    };
                    let bounds = program.bounds(None).ok_or(Fault::InvalidState)?;
                    let Some(handler) = Handler::find(host, budget, program, bounds, context.pc)?
                    else {
                        budget.check(host)?;
                        return Err(ExecutionError::Exception(value));
                    };
                    context.unwind(host, budget, environments, handler.scopes)?;
                    write(slots, handler.dst, value)?;
                    context.pc = handler.target;
                }
                Step::Return(value) => {
                    budget.check(host)?;
                    return Ok(value);
                }
            }
        }
    }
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
