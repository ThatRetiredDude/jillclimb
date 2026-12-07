//! Resolve guest bindings and properties against realm-local state.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_bytecode::{ConstantId, Cursor, FunctionId, Goal, Program, Register, UnaryOp};
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_environment::{EnvironmentHost, EnvironmentId, ScopeKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_lexical::{Access, Bindings, Candidate};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;
use jillclimb_vm_flow::{Resume, Step, read};
use jillclimb_vm_private::Private;

/// Operations that inspect an environment record or a class's private names.
pub enum Binding<'a> {
    Name(ConstantId, Name),
    StoreScriptFunction(ConstantId, Value),
    StoreBlockFunction(ConstantId, Value),
    Resolved(Cursor, Resolved, &'a [Value]),
    Private(ConstantId, Value, Private),
}

impl Binding<'_> {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        program: &Program<B>,
        context: &jillclimb_cursor::Cursor,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let (id, op) = match self {
            Self::Resolved(key, op, slots) => {
                return pin!(op.run(&mut bindings, program, context.function, slots, key)).await;
            }
            Self::Private(id, receiver, op) => {
                return Ok(pin!(op.run(&mut bindings, program, context, id, receiver))
                    .await?
                    .into());
            }
            Self::Name(id, op) => (id, op),
            Self::StoreScriptFunction(id, value) => {
                // Eval closures capture the current lexical environment,
                // but §19.2.1.4 installs them in the variable environment.
                let options = program.options();
                if context.depth != 0
                    || context.function.is_some()
                    || context.current != context.base
                    || !matches!(options.goal, Goal::Script | Goal::Eval)
                    || ((options.goal == Goal::Script || options.strict)
                        && context.variable_scope != context.base)
                    || matches!(
                        bindings.env.kind(context.variable_scope)?,
                        ScopeKind::Catch | ScopeKind::Class(_) | ScopeKind::With(_)
                    )
                {
                    return Err(Fault::InvalidState);
                }
                bindings.scope = context.variable_scope;
                (id, Name::Store(value, false))
            }
            Self::StoreBlockFunction(id, value) => {
                // Only a nested scope can project a function. Keep the caller's
                // cursor intact when selecting the variable environment.
                if context.depth == 0 || context.current == context.variable_scope {
                    return Err(Fault::InvalidState);
                }
                bindings.scope = context.variable_scope;
                (id, Name::StoreBlockFunction(context.base, value))
            }
        };
        pin!(op.run(&mut bindings, program, id)).await
    }
}

pub enum Name {
    Resolve(Cursor),
    Read(Register),
    Typeof(Register),
    Initialize(Value),
    Store(Value, bool),
    StoreBlockFunction(EnvironmentId, Value),
    Delete(Register),
}

impl Name {
    async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        id: ConstantId,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let name = pin!(jillclimb_lexical::intern_name(
            bindings.host,
            bindings.budget,
            bindings.heap,
            program,
            id
        ))
        .await?;
        let (access, action) = match self {
            Self::Resolve(dst) => {
                let Candidate::Done(reference) = bindings.resolve_from(bindings.scope, name)?
                else {
                    // TODO(anp) Resume a with candidate after testing @@unscopables.
                    return Err(Fault::Unsupported);
                };
                let target = reference.target().map(EnvironmentId::index);
                return Ok(Step::SaveReference(dst, name, target));
            }
            Self::Read(dst) => (bindings.load(name, false)?, Completion::Read(dst)),
            Self::Typeof(dst) => (bindings.load(name, true)?, Completion::Typeof(dst)),
            Self::Initialize(value) => {
                bindings.initialize(name, value)?;
                return Ok(Step::Next);
            }
            Self::Store(value, strict) => (
                pin!(bindings.store(name, value, strict)).await?,
                Completion::Store(value),
            ),
            Self::StoreBlockFunction(base, value) => (
                pin!(bindings.store_block_function(base, name, value)).await?,
                Completion::Store(value),
            ),
            Self::Delete(dst) => {
                return Ok(Step::Write(dst, Value::Boolean(bindings.delete(name)?)));
            }
        };
        pin!(action.finish(bindings, access)).await
    }
}

/// Use the binding captured before evaluating the RHS. Recheck its
/// name, scope ancestry and any changes to the binding in that scope.
pub enum Resolved {
    Read(Register),
    Receiver(Register),
    Store(Register, bool),
}

impl Resolved {
    async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        function: Option<FunctionId>,
        slots: &[Value],
        cursor: Cursor,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let (name, target) = jillclimb_reference_slot::read(slots, cursor)?;
        let reference = bindings.reference(name, target)?;
        let (access, action) = match self {
            Self::Read(dst) => {
                let strict = if let Some(id) = function {
                    program.function(id).ok_or(Fault::InvalidState)?.strict
                } else {
                    program.options().strict || program.options().goal == Goal::Module
                };
                (
                    bindings.get_resolved(reference, strict, false)?,
                    Completion::Read(dst),
                )
            }
            Self::Receiver(dst) => return Ok(Step::Write(dst, bindings.with_base(reference)?)),
            Self::Store(src, strict) => {
                let value = read(slots, src)?;
                (
                    pin!(bindings.put_resolved(reference, value, strict)).await?,
                    Completion::Store(value),
                )
            }
        };
        pin!(action.finish(bindings, access)).await
    }
}

/// Immediate and saved references have the same accessor call protocol.
enum Completion {
    Read(Register),
    Typeof(Register),
    Store(Value),
}

impl Completion {
    async fn finish<H>(
        self,
        bindings: &mut Bindings<'_, H>,
        access: Access,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
    {
        let dst = match self {
            Self::Read(dst) | Self::Typeof(dst) => Some(dst),
            Self::Store(_) => None,
        };
        Ok(match access {
            Access::Error(kind) => Step::Error(kind),
            Access::Throw(error) => Step::Throw(error),
            Access::Call { function, receiver } => {
                let args = match self {
                    Self::Read(_) | Self::Typeof(_) => Arguments::None,
                    Self::Store(value) => Arguments::One(value),
                };
                Step::operation(
                    dst,
                    CallStep::Call {
                        callee: function,
                        receiver: Value::Object(receiver),
                        args,
                        resume: Resume::Name {
                            typeof_name: matches!(self, Self::Typeof(_)),
                        },
                    },
                )
            }
            Access::Value(value) => {
                if matches!(self, Self::Typeof(_)) {
                    let result = pin!(jillclimb_expressions::unary(
                        bindings.host,
                        bindings.budget,
                        bindings.heap,
                        UnaryOp::Typeof,
                        value,
                    ))
                    .await?;
                    Step::builtin(dst, result)
                } else if let Some(dst) = dst {
                    Step::Write(dst, value)
                } else {
                    Step::Next
                }
            }
        })
    }
}

/// Arrows and direct eval can inherit a method's this binding. Recheck
/// the actual home on each operation even for imported bytecode.
pub enum Super {
    Base(Register),
    Read(Register, Register),
    Store(Register, Register, bool),
}

impl Super {
    pub async fn run<H>(
        self,
        bindings: &mut Bindings<'_, H>,
        slots: &[Value],
        integers: &mut BigInts<H>,
        buffers: &mut Buffers<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost + BigIntHost + BufferHost,
    {
        let host = bindings.host;
        let budget = &mut *bindings.budget;
        let heap = &mut *bindings.heap;
        let callee = bindings
            .env
            .this(host, budget, bindings.scope)?
            .and_then(|binding| binding.callee)
            .ok_or(Fault::InvalidState)?;
        let home = heap.home(callee)?.ok_or(Fault::InvalidState)?;
        let reference = match self {
            Self::Base(dst) => {
                let base = heap.prototype(home)?.map_or(Value::Null, Value::Object);
                return Ok(Step::Write(dst, base));
            }
            Self::Read(reference, _) | Self::Store(reference, _, _) => reference,
        };
        // Use the captured base even when a key conversion, accessor or RHS
        // changed the prototype. A null base fails before any key coercion.
        let first = usize::try_from(reference.0).map_err(|_| Fault::Overflow)?;
        let &[receiver, key, base] = slots
            .get(first..)
            .and_then(<[Value]>::first_chunk::<3>)
            .ok_or(Fault::InvalidState)?;
        if matches!(base, Value::Null) {
            return Ok(Step::Error(ErrorKind::Type));
        }
        let Value::Object(base) = base else {
            return Err(Fault::InvalidState);
        };
        let (dst, action) = match self {
            Self::Read(_, dst) => (Some(dst), Action::GetFrom(base)),
            Self::Store(_, value, strict) => (
                None,
                Action::SetFrom {
                    base,
                    value: read(slots, value)?,
                    strict,
                },
            ),
            Self::Base(_) => return Err(Fault::InvalidState),
        };
        let mut views = jillclimb_view_access::Views {
            host,
            budget,
            heap,
            integers,
            buffers,
        };
        let step = pin!(jillclimb_view_reference::begin(
            &mut views, receiver, key, action
        ))
        .await?;
        Ok(Step::operation(dst, step.map_resume(Resume::Property)))
    }
}

pub enum Property {
    Key(Register, Value),
    Object(Register),
    Array(Register),
    Define(Value, Value, Value),
    Get(Register, Value, Value),
    Delete(Register, Value, Value, bool),
    Set(Value, Value, Value, bool),
}

impl Property {
    pub async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        buffers: &mut Buffers<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost + BufferHost,
    {
        let (dst, receiver, key, action) = match self {
            Self::Object(dst) => {
                let result = pin!(jillclimb_access_vm::new_object(host, budget, heap)).await?;
                return Ok(Step::builtin(Some(dst), result));
            }
            Self::Array(dst) => {
                let result = pin!(jillclimb_access_vm::new_array(host, budget, heap)).await?;
                return Ok(Step::builtin(Some(dst), result));
            }
            Self::Key(dst, key) => (Some(dst), Value::Undefined, key, Action::ResolveKey),
            Self::Delete(dst, receiver, key, strict) => {
                (Some(dst), receiver, key, Action::Delete { strict })
            }
            Self::Get(dst, receiver, key) => (Some(dst), receiver, key, Action::Get),
            Self::Define(receiver, key, value) => (None, receiver, key, Action::Define(value)),
            Self::Set(receiver, key, value, strict) => {
                (None, receiver, key, Action::Set { value, strict })
            }
        };
        let mut views = jillclimb_view_access::Views {
            host,
            budget,
            heap,
            integers,
            buffers,
        };
        let step = pin!(jillclimb_view_reference::begin(
            &mut views, receiver, key, action
        ))
        .await?;
        Ok(Step::operation(dst, step.map_resume(Resume::Property)))
    }
}
