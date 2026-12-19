//! Resolve guest bindings and properties against realm-local state.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_bytecode::{BytecodeError, ConstantId, Cursor, FunctionId, Goal, Program, Register};
use jillclimb_call::{CallStep, ErrorKind};
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, ScopeKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_lexical::{Bindings, Candidate};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_value::Value;
use jillclimb_view_reference::Inherited;
use jillclimb_vm_flow::{Resume, Step, read};
use jillclimb_vm_name::Operation;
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
        programs: &Programs<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
        B: AsRef<[u8]>,
    {
        let (id, op) = match self {
            Self::Resolved(key, op, slots) => {
                return pin!(op.run(&mut bindings, program, context.function, slots, key)).await;
            }
            Self::Private(id, receiver, op) => {
                return Ok(
                    pin!(op.run(&mut bindings, program, context, id, receiver, programs))
                        .await?
                        .into(),
                );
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
        pin!(op.run(&mut bindings, program, context.function, id)).await
    }
}

pub enum Name {
    Resolve(Cursor),
    Read(Register, bool),
    Typeof(Register, bool),
    Initialize(Value),
    Store(Value, bool),
    StoreBlockFunction(EnvironmentId, Value),
    Delete(Register),
}

impl Name {
    /// Map completed operations at their return sites to limit stack
    /// space for intermediate results with large host errors.
    async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        function: Option<FunctionId>,
        id: ConstantId,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
        B: AsRef<[u8]>,
    {
        let operand = pin!(bindings.operand(program, id)).await?;
        let name = operand.name();
        let mut selected = None;
        let (dst, operation) = match self {
            Self::Resolve(cursor) => (None, Operation::Resolve(cursor)),
            Self::Read(dst, site) | Self::Typeof(dst, site) => {
                let strict = match strict_frame(program, function) {
                    Ok(frame) => frame || site,
                    Err(error) => return Err(error.widen()),
                };
                let typeof_name = matches!(self, Self::Typeof(..));
                if !typeof_name && let Some(value) = operand.into_local() {
                    if let Err(stop) = bindings.budget.poll(bindings.host) {
                        return Err(stop.fault());
                    }
                    return Ok(Step::Write(dst, value));
                }
                (
                    Some(dst),
                    Operation::Read {
                        strict,
                        typeof_name,
                    },
                )
            }
            Self::Initialize(value) => {
                return bindings.initialize(name, value).map(|()| Step::Next);
            }
            Self::Store(value, strict) => (None, Operation::Store { value, strict }),
            Self::StoreBlockFunction(base, value) => {
                // Skip name resolution, not the object environment's
                // HasProperty and Set operations on the selected global.
                let Some(target) = bindings.block_function_target(base, name)? else {
                    return Ok(Step::Next);
                };
                selected = Some(target);
                (
                    None,
                    Operation::Store {
                        value,
                        strict: false,
                    },
                )
            }
            Self::Delete(dst) => (Some(dst), Operation::Delete),
        };
        let candidate = match selected {
            Some(target) => Candidate::Done(target),
            None => bindings.resolve_from(bindings.scope, name)?,
        };
        pin!(operation.begin(bindings, candidate))
            .await
            .map(|next| name_step(dst, &next))
    }
}

/// Use the binding captured before evaluating the RHS. Recheck its
/// name, scope ancestry and any changes to the binding in that scope.
pub enum Resolved {
    Read(Register, bool),
    Receiver(Register),
    Store(Register, bool),
}

impl Resolved {
    /// Register and function checks cannot produce a host error. Keep
    /// those results small while rechecking the saved target and operands.
    async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        function: Option<FunctionId>,
        slots: &[Value],
        cursor: Cursor,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
        B: AsRef<[u8]>,
    {
        let (name, target) = match jillclimb_reference_slot::read(slots, cursor) {
            Ok(reference) => reference,
            Err(error) => return Err(error.widen()),
        };
        let reference = bindings.reference(name, target)?;
        let (dst, operation) = match self {
            Self::Read(dst, site) => (
                Some(dst),
                Operation::Read {
                    strict: match strict_frame(program, function) {
                        Ok(frame) => frame || site,
                        Err(error) => return Err(error.widen()),
                    },
                    typeof_name: false,
                },
            ),
            Self::Receiver(dst) => return Ok(Step::Write(dst, bindings.with_base(reference)?)),
            Self::Store(src, strict) => (
                None,
                Operation::Store {
                    strict,
                    value: match read(slots, src) {
                        Ok(value) => value,
                        Err(error) => return Err(error.widen()),
                    },
                },
            ),
        };
        pin!(operation.begin(bindings, Candidate::Done(reference)))
            .await
            .map(|next| name_step(dst, &next))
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
        H: HeapHost
            + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
            + BigIntHost
            + BufferHost,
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
            Self::Read(_, dst) => (Some(dst), Inherited::Get(base)),
            Self::Store(_, value, strict) => (
                None,
                Inherited::Set {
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
        let step = pin!(action.begin(&mut views, receiver, key)).await;
        property_step(dst, step)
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
        .await;
        property_step(dst, step)
    }
}

// Finish property lookup before constructing its VM continuation.
// The two result types reserve large native temporaries in debug builds.
fn property_step<E>(
    dst: Option<Register>,
    result: Result<CallStep<jillclimb_view_reference::Resume>, Fault<E>>,
) -> Result<Step, Fault<E>> {
    Ok(Step::operation(dst, result?.map_resume(Resume::Property)))
}

/// Class heritage and computed keys can be strict inside a sloppy frame.
/// An imported selector cannot weaken the current function or script.
pub fn strict_frame<E, B>(
    program: &Program<B>,
    function: Option<FunctionId>,
) -> Result<bool, Fault<E>>
where
    B: AsRef<[u8]>,
{
    let options = program.options();
    let script = options.strict || options.goal == Goal::Module;
    if let Some(id) = function {
        let body = program
            .function(id)
            .ok_or(Fault::Bytecode(BytecodeError::Function))?;
        Ok(script || body.strict)
    } else {
        Ok(script)
    }
}

fn name_step(dst: Option<Register>, step: &jillclimb_vm_name::Step) -> Step {
    match *step {
        jillclimb_vm_name::Step::Save(cursor, reference) => {
            let target = reference.target().map(EnvironmentId::index);
            Step::SaveReference(cursor, reference.name(), target)
        }
        jillclimb_vm_name::Step::Access(step) => {
            Step::operation(dst, step.map_resume(Resume::Name))
        }
    }
}
