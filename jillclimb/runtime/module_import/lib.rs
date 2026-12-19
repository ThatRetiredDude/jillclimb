//! `EvaluateImportCall` after the argument expressions have completed.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::ImportPhase;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ImportShell, ObjectKind, PendingGetter};
use jillclimb_import_permission::{ImportAttributes, ImportGrant};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::{ModuleName, ObjectId, PropertyKey, StringId, Value};

/// Resolve the caller before any conversion can run guest code. The
/// caller's identity never grants permission to load a module.
pub struct Caller<'a, H: JobHost> {
    referrer: PendingGetter<Option<Origin>>,
    jobs: &'a mut Jobs<H>,
}

impl<'a, H: JobHost + HeapHost + ProgramHost> Caller<'a, H> {
    pub fn new(
        jobs: &'a mut Jobs<H>,
        heap: &mut Heap<H>,
        budget: &Budget,
        grant: Option<&ImportGrant>,
        programs: &Programs<H>,
        code: Option<CodeId>,
    ) -> Result<Self, Fault<H::Error>> {
        let referrer = if let Some(id) = code
            && grant.is_some()
            && heap.realm() == jillclimb_value::RealmId::PRIMARY
        {
            // Generated code can inherit a different origin at the same
            // index in a sibling registry. Check before flattening that link.
            heap.check_payer(budget)?;
            heap.check_programs(programs.registry(budget)?)?;
            programs.source_of(id)?.map(Origin)
        } else {
            None
        };
        Ok(Self {
            referrer: heap.suspend_getter(referrer)?,
            jobs,
        })
    }
}

/// Retain the admitted origin across guest conversions.
#[derive(Clone, Copy, Debug)]
struct Origin(CodeId);

/// Evaluated operands and the phase specified by the instruction.
pub struct Request {
    pub phase: ImportPhase,
    pub specifier: Value,
    pub options: Value,
}

/// The promise is inaccessible to guest code until the import call returns.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    promise: ImportShell,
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
    H: HeapHost
        + BigIntHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + ImportAttributes,
{
    let referrer = caller.referrer.enter(heap)?.map(|Origin(code)| code.0);
    let prototype = heap.intrinsic(Intrinsic::PromisePrototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let promise = heap.create_import_shell(host, budget, Some(prototype), referrer)?;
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
        caller.jobs,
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
    H: HeapHost
        + BigIntHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + ImportAttributes,
{
    heap.check_payer(budget)?;
    state.promise.check(heap)?;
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
    pin!(advance(
        host,
        budget,
        heap,
        state.promise,
        jobs,
        state.phase,
        next
    ))
    .await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    promise: ImportShell,
    jobs: &mut Jobs<H>,
    phase: ImportPhase,
    mut next: Next,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner> + ImportAttributes,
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
                    1 if H::SUPPORTS_TYPE => typed_request(host, budget, heap, name, object)?,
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
                let request = promise.prepare(heap, name)?;
                budget.check_charge(host, Resource::Jobs, 1)?;
                pin!(jobs.reserve(host, budget)).await?;
                let promise = heap.enqueue_import(host, budget, jobs, request)?;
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
                    phase,
                    conversion,
                }));
            }
        };
    };
    let promise = heap.reject_import(host, budget, promise, reason)?;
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
