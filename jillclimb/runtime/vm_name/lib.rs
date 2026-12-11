//! Identifier operations shared by the initial instruction and its guest callbacks.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_bytecode::{Cursor, UnaryOp};
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_lexical::{Access, Bindings, Candidate, Reference};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

/// A resolution can be saved before evaluating arguments or the RHS.
/// Reading or writing it later must not re-evaluate @@unscopables.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Resolve(Cursor),
    Read { strict: bool, typeof_name: bool },
    Store { strict: bool, value: Value },
    Delete,
}

impl Operation {
    pub fn begin<H>(
        self,
        bindings: &mut Bindings<'_, H>,
        candidate: Candidate,
    ) -> impl Future<Output = Result<Step, Fault<H::Error>>> + Send
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let pending = Pending {
            scope: bindings.scope,
            phase: self.choose(candidate),
        };
        pending.finish(bindings, Value::Undefined)
    }

    const fn choose(self, candidate: Candidate) -> Phase {
        match candidate {
            Candidate::Done(reference) => Phase::Selected(self, reference),
            Candidate::With(reference, object) | Candidate::Global(reference, object) => {
                Phase::Lookup(self, Lookup::Has(reference, object))
            }
        }
    }
}

pub enum Step {
    Save(Cursor, Reference),
    Access(CallStep<Resume>),
}

impl Step {
    /// A sloppy block function is projected onto the variable environment
    /// without consulting intervening object environments.
    pub fn projection(scope: EnvironmentId, value: Value, access: Access) -> Self {
        let pending = Pending {
            scope,
            phase: Phase::Finish { typeof_name: false },
        };
        let step = accessor(access, Arguments::One(value));
        Self::Access(step.map_resume(|()| Resume(Next::Name(pending))))
    }

    fn mutation(step: CallStep<jillclimb_access_vm::Resume>) -> Self {
        Self::Access(step.map_resume(|next| Resume(Next::Mutation(next))))
    }

    const fn complete(result: BuiltinStep) -> Self {
        Self::Access(Complete(result))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    pub async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let pending = match self.0 {
            Next::Name(pending) => pending,
            Next::Mutation(next) => {
                let step = pin!(jillclimb_access_vm::resume_resolved(
                    host, budget, heap, next, result
                ))
                .await?;
                return Ok(Step::mutation(step));
            }
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => {
                heap.check_value(value)?;
                value
            }
            Err(reason) => {
                heap.check_value(reason)?;
                return Ok(Step::complete(Throw(reason)));
            }
        };
        let mut bindings = Bindings {
            host,
            budget,
            heap,
            env,
            scope: pending.scope,
        };
        pin!(pending.finish(&mut bindings, value)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Name(Pending),
    Mutation(jillclimb_access_vm::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    scope: EnvironmentId,
    phase: Phase,
}

impl Pending {
    /// Use the explicit guest stack for an observable lookup. All
    /// synchronous lookup frames exit before a mutation polls the host.
    fn select<H>(
        &mut self,
        bindings: &mut Bindings<'_, H>,
        mut result: Value,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        loop {
            let step = match self.phase {
                Phase::Lookup(op, query) => self.lookup(bindings, op, query, result),
                Phase::Selected(op, reference) => {
                    // Only reads and writes retest property presence. Save
                    // the selected base before an RHS or argument can run.
                    let (strict, access) = match op {
                        Operation::Resolve(dst) => return Ok(Decision::Save(dst, reference)),
                        Operation::Delete => {
                            if let Value::Object(object) = bindings.with_base(reference)? {
                                return Ok(Decision::Mutation(
                                    object,
                                    reference.name(),
                                    Action::Delete { strict: false },
                                ));
                            }
                            let deleted = bindings.delete_resolved(reference)?;
                            return Ok(Decision::Access(Complete(Return(Value::Boolean(deleted)))));
                        }
                        Operation::Read {
                            strict,
                            typeof_name,
                        } => (strict, Use::Read { typeof_name }),
                        Operation::Store { strict, value } => (strict, Use::Store(value)),
                    };
                    if !strict
                        && reference.target().is_none()
                        && let Use::Store(value) = access
                    {
                        return Ok(Decision::Mutation(
                            bindings.global()?,
                            reference.name(),
                            Action::Set { value, strict },
                        ));
                    }
                    if let Some(object) = bindings.object_environment(reference)? {
                        let name = reference.name();
                        self.phase = Phase::StillExists {
                            object,
                            name,
                            access,
                            strict,
                        };
                        jillclimb_proxy_trap::has_key(
                            bindings.host,
                            bindings.budget,
                            bindings.heap,
                            object,
                            PropertyKey::String(name),
                        )
                    } else {
                        match access {
                            Use::Read { typeof_name } => {
                                self.phase = Phase::Finish { typeof_name };
                                let value =
                                    bindings.get_resolved(reference, strict, typeof_name)?;
                                Ok(accessor(value, Arguments::None))
                            }
                            Use::Store(value) => {
                                self.phase = Phase::Finish { typeof_name: false };
                                return Ok(Decision::Store(reference, value, strict));
                            }
                        }
                    }
                }
                // ECMA-262 §9.1.1.2.5–6. A sloppy store will attempt
                // [[Set]] even if the property disappeared during the RHS.
                Phase::StillExists {
                    object,
                    name,
                    access,
                    strict,
                } => {
                    let found = boolean(result)?;
                    if !found && strict {
                        return Ok(Decision::Access(Complete(Error(ErrorKind::Reference))));
                    }
                    match access {
                        Use::Read { typeof_name } => {
                            self.phase = Phase::Finish { typeof_name };
                            if !found {
                                result = Value::Undefined;
                                continue;
                            }
                            jillclimb_proxy_trap::read_key(
                                bindings.host,
                                bindings.budget,
                                bindings.heap,
                                object,
                                PropertyKey::String(name),
                                Value::Object(object),
                            )
                        }
                        Use::Store(value) => {
                            return Ok(Decision::Mutation(
                                object,
                                name,
                                Action::Set { value, strict },
                            ));
                        }
                    }
                }
                Phase::Finish { typeof_name: true } => return Ok(Decision::Typeof(result)),
                Phase::Finish { typeof_name: false } => {
                    return Ok(Decision::Access(Complete(Return(result))));
                }
            }?;
            if let Complete(Return(value)) = step {
                result = value;
            } else {
                return Ok(Decision::Access(step));
            }
        }
    }

    async fn finish<H>(
        mut self,
        bindings: &mut Bindings<'_, H>,
        result: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let step = match self.select(bindings, result)? {
            Decision::Save(dst, reference) => return Ok(Step::Save(dst, reference)),
            Decision::Typeof(value) => {
                let step = pin!(jillclimb_expressions::unary(
                    bindings.host,
                    bindings.budget,
                    bindings.heap,
                    UnaryOp::Typeof,
                    value
                ))
                .await?;
                return Ok(Step::complete(step));
            }
            Decision::Access(step) => step,
            Decision::Store(reference, value, strict) => {
                let access = pin!(bindings.put_resolved(reference, value, strict)).await?;
                accessor(access, Arguments::One(value))
            }
            Decision::Mutation(object, name, action) => {
                let step = pin!(jillclimb_access_vm::resolved(
                    bindings.host,
                    bindings.budget,
                    bindings.heap,
                    Value::Object(object),
                    PropertyKey::String(name),
                    action
                ))
                .await?;
                return Ok(Step::mutation(step));
            }
        };
        Ok(Step::Access(step.map_resume(|()| Resume(Next::Name(self)))))
    }

    /// ECMA-262 §9.1.1.2.1. An absent name never consults the exclusion
    /// object. Inherited getters see the original receiver.
    fn lookup<H>(
        &mut self,
        bindings: &mut Bindings<'_, H>,
        op: Operation,
        query: Lookup,
        result: Value,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let host = bindings.host;
        let heap = &*bindings.heap;
        let budget = &mut *bindings.budget;
        let (reference, skip) = match query {
            Lookup::Has(reference, object) => {
                self.phase = Phase::Lookup(op, Lookup::Found(reference, object));
                let key = PropertyKey::String(reference.name());
                return jillclimb_proxy_trap::has_key(host, budget, heap, object, key);
            }
            Lookup::Found(reference, object) => {
                // The global object record never consults @@unscopables.
                // A miss here also ends the environment search.
                if bindings
                    .env
                    .is_global(reference.target().ok_or(Fault::InvalidState)?)?
                {
                    let selected = if boolean(result)? {
                        reference
                    } else {
                        bindings.reference(reference.name(), None)?
                    };
                    self.phase = Phase::Selected(op, selected);
                    return Ok(Complete(Return(Value::Undefined)));
                }
                if boolean(result)? {
                    self.phase = Phase::Lookup(op, Lookup::Unscopables(reference));
                    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Unscopables)?);
                    return jillclimb_proxy_trap::read_key(
                        host,
                        budget,
                        heap,
                        object,
                        key,
                        Value::Object(object),
                    );
                }
                (reference, true)
            }
            Lookup::Unscopables(reference) => {
                if let Value::Object(object) = result {
                    self.phase = Phase::Lookup(op, Lookup::Blocked(reference));
                    let key = PropertyKey::String(reference.name());
                    return jillclimb_proxy_trap::read_key(host, budget, heap, object, key, result);
                }
                (reference, false)
            }
            Lookup::Blocked(reference) => (reference, jillclimb_coerce::to_boolean(heap, result)?),
        };
        self.phase = if skip {
            let scope = reference.target().ok_or(Fault::InvalidState)?;
            let outer = bindings.env.outer(scope)?.ok_or(Fault::InvalidState)?;
            // The candidate came from this walk. Advance the starting scope
            // so each outer link is visited once, even across callbacks.
            bindings.scope = outer;
            self.scope = outer;
            op.choose(bindings.resolve_from(outer, reference.name())?)
        } else {
            Phase::Selected(op, reference)
        };
        Ok(Complete(Return(Value::Undefined)))
    }
}

enum Decision {
    Save(Cursor, Reference),
    Access(CallStep<()>),
    Store(Reference, Value, bool),
    Mutation(ObjectId, StringId, Action),
    Typeof(Value),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup(Operation, Lookup),
    Selected(Operation, Reference),
    StillExists {
        object: ObjectId,
        name: StringId,
        access: Use,
        strict: bool,
    },
    Finish {
        typeof_name: bool,
    },
}

#[derive(Clone, Copy, Debug)]
enum Use {
    Read { typeof_name: bool },
    Store(Value),
}

#[derive(Clone, Copy, Debug)]
enum Lookup {
    Has(Reference, ObjectId),
    Found(Reference, ObjectId),
    Unscopables(Reference),
    Blocked(Reference),
}

const fn accessor(access: Access, args: Arguments) -> CallStep<()> {
    match access {
        Access::Error(kind) => Complete(Error(kind)),
        Access::Throw(reason) => Complete(Throw(reason)),
        Access::Value(value) => Complete(Return(value)),
        Access::Call { function, receiver } => CallStep::Call {
            callee: function,
            receiver: Value::Object(receiver),
            args,
            resume: (),
        },
    }
}

const fn boolean<E>(result: Value) -> Result<bool, Fault<E>> {
    let Value::Boolean(value) = result else {
        return Err(Fault::InvalidState);
    };
    Ok(value)
}
