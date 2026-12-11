//! `EvaluateImportCall` after the argument expressions have completed.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::ImportPhase;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_import_permission::ImportHost;
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Capability, Fault, Resource};
use jillclimb_value::{ModuleName, ObjectId, PropertyKey, StringId, Value};

/// Resolve the caller before any conversion can run guest code. The
/// caller's identity never grants permission to load a module.
pub struct Caller<'a, H: JobHost> {
    pub referrer: Option<u32>,
    pub jobs: &'a mut Jobs<H>,
}

/// Evaluated operands and the phase specified by the instruction.
pub struct Request {
    pub phase: ImportPhase,
    pub specifier: Value,
    pub options: Value,
}

/// The promise is inaccessible to guest code until the import call returns.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    promise: ObjectId,
    referrer: Option<u32>,
    phase: ImportPhase,
    conversion: Conversion,
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Specifier(Value, jillclimb_operand::Resume),
    With(StringId),
    Attributes(StringId, jillclimb_own_properties::Resume),
}

enum Next {
    Options(Value, Value),
    Attributes(StringId, Value),
    Collected(StringId, Value),
    Request(ModuleName),
    Step(CallStep<Conversion>),
}

impl Next {
    fn specifier(options: Value, step: CallStep<jillclimb_operand::Resume>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Options(value, options)
        } else {
            Self::Step(step.map_resume(|next| Conversion::Specifier(options, next)))
        }
    }

    fn with(name: StringId, step: CallStep<()>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Attributes(name, value)
        } else {
            Self::Step(step.map_resume(|()| Conversion::With(name)))
        }
    }

    fn entries(name: StringId, step: CallStep<jillclimb_own_properties::Resume>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Collected(name, value)
        } else {
            Self::Step(step.map_resume(|next| Conversion::Attributes(name, next)))
        }
    }

    const fn invalid() -> Self {
        Self::Step(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    caller: Caller<'_, H>,
    request: Request,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost + JobHost + ImportHost,
{
    let prototype = heap.intrinsic(Intrinsic::PromisePrototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let promise = {
        let mut batch = heap.batch();
        let pair = jillclimb_promise_objects::new_promise(host, budget, &mut batch, prototype)?;
        batch.commit();
        pair.promise()
    };
    let step = pin!(jillclimb_operand::begin_string(
        host,
        budget,
        heap,
        integers,
        request.specifier
    ))
    .await?;
    pin!(advance(
        host,
        budget,
        heap,
        promise,
        caller,
        request.phase,
        Next::specifier(request.options, step)
    ))
    .await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    jobs: &mut Jobs<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost + JobHost + ImportHost,
{
    let next = match state.conversion {
        Conversion::Specifier(options, next) => {
            let step = pin!(jillclimb_operand::resume(
                host, budget, heap, integers, next, result
            ))
            .await?;
            Next::specifier(options, step)
        }
        Conversion::With(name) => match result {
            Ok(value) => Next::Attributes(name, value),
            Err(reason) => Next::Step(CallStep::Complete(BuiltinStep::Throw(reason))),
        },
        Conversion::Attributes(name, next) => {
            let step = pin!(jillclimb_own_properties::resume(
                host, budget, heap, next, result
            ))
            .await?;
            Next::entries(name, step)
        }
    };
    let caller = Caller {
        referrer: state.referrer,
        jobs,
    };
    pin!(advance(
        host,
        budget,
        heap,
        state.promise,
        caller,
        state.phase,
        next
    ))
    .await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    promise: ObjectId,
    caller: Caller<'_, H>,
    phase: ImportPhase,
    mut next: Next,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + JobHost + ImportHost,
{
    let reason = loop {
        budget.charge_fuel(host, 1).await?;
        next = match next {
            Next::Options(Value::String(name), Value::Undefined)
            | Next::Attributes(name, Value::Undefined) => Next::Request(name.into()),
            Next::Options(Value::String(name), Value::Object(options)) => {
                let step = pin!(jillclimb_proxy_trap::read_named(
                    host,
                    budget,
                    heap,
                    options,
                    &b"with".map(u16::from)
                ))
                .await?;
                Next::with(name, step)
            }
            Next::Attributes(name, object @ Value::Object(_)) => {
                // Even if the first attribute is invalid, later getters must
                // run and a throw from any getter takes precedence.
                let step = pin!(jillclimb_own_properties::begin(
                    host,
                    budget,
                    heap,
                    object,
                    Properties::Entries
                ))
                .await?;
                Next::entries(name, step)
            }
            Next::Options(Value::String(_), _) | Next::Attributes(..) => Next::invalid(),
            Next::Collected(name, Value::Object(object)) => {
                let ObjectKind::Array { length, .. } = heap.kind(object)? else {
                    return Err(Fault::InvalidState);
                };
                match length {
                    0 => Next::Request(name.into()),
                    1 if H::IMPORT_TYPE => typed_request(host, budget, heap, name, object)?,
                    _ => Next::invalid(),
                }
            }
            Next::Options(..) | Next::Collected(..) => return Err(Fault::InvalidState),
            // TODO(anp) Route other phases only to loaders that explicitly
            // authorize source objects or deferred namespaces.
            Next::Request(_) if phase != ImportPhase::Evaluation => {
                return Err(Fault::Unsupported);
            }
            Next::Request(name) => {
                heap.string(name.specifier)?;
                let Some(referrer) = caller.referrer else {
                    return Err(Fault::MissingCapability(Capability::ModuleLoader));
                };
                // Conversion may have invoked a function from another
                // realm. The initiating promise retains its original owner.
                if heap.realm() != jillclimb_value::RealmId::PRIMARY
                    || heap.realm_of(promise)? != jillclimb_value::RealmId::PRIMARY
                {
                    return Err(Fault::MissingCapability(Capability::ModuleLoader));
                }
                jillclimb_import_permission::require(host.imports())?;
                budget.check_charge(host, Resource::Jobs, 1)?;
                pin!(caller.jobs.reserve(host, budget)).await?;
                let ObjectKind::Promise(mut state) = heap.kind(promise)? else {
                    return Err(Fault::InvalidState);
                };
                let request = Import {
                    promise,
                    referrer,
                    name,
                };
                jillclimb_import_permission::require(host.imports())?;
                caller.jobs.import(host, budget, &mut state, request)?;
                heap.set_kind(promise, ObjectKind::Promise(state))?;
                jillclimb_import_permission::require(host.imports())?;
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                    promise,
                ))));
            }
            Next::Step(CallStep::Complete(BuiltinStep::Throw(value))) => break value,
            Next::Step(CallStep::Complete(BuiltinStep::Error(kind))) => {
                break pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?;
            }
            Next::Step(step) => {
                return Ok(step.map_resume(|conversion| Resume {
                    promise,
                    referrer: caller.referrer,
                    phase,
                    conversion,
                }));
            }
        };
    };
    heap.check_value(reason)?;
    if heap.kind(promise)? != ObjectKind::Promise(Promise::new(promise).0) {
        return Err(Fault::InvalidState);
    }
    budget.check(host)?;
    heap.set_kind(
        promise,
        ObjectKind::Promise(Promise::completed(promise, Err(reason))),
    )?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
        promise,
    ))))
}

/// Entries are private arrays of own data properties. Reading them must
/// never revisit an attribute getter or consult Array.prototype.
fn typed_request<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    specifier: StringId,
    entries: ObjectId,
) -> Result<Next, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut entry = |object, index| {
        let key = heap
            .find_index(host, budget, index)?
            .ok_or(Fault::InvalidState)?;
        let descriptor = heap
            .own(host, budget, object, PropertyKey::String(key))?
            .ok_or(Fault::InvalidState)?;
        match descriptor.kind {
            jillclimb_property::Kind::Data { value, .. } => Ok(value),
            jillclimb_property::Kind::Accessor { .. } => Err(Fault::InvalidState),
        }
    };
    let Value::Object(pair) = entry(entries, 0)? else {
        return Err(Fault::InvalidState);
    };
    let Value::String(key) = entry(pair, 0)? else {
        return Err(Fault::InvalidState);
    };
    let Value::String(value) = entry(pair, 1)? else {
        return Ok(Next::invalid());
    };
    if heap.string(key)? != b"type".map(u16::from) {
        return Ok(Next::invalid());
    }
    heap.string(value)?;
    Ok(Next::Request(ModuleName {
        specifier,
        module_type: Some(value),
    }))
}
