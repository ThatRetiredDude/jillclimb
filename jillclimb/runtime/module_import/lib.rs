//! `EvaluateImportCall` after both argument expressions have completed.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::Promise;
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Capability, Fault, Resource};
use jillclimb_value::{ObjectId, StringId, Value};

/// The promise is inaccessible to guest code until the import call returns.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    promise: ObjectId,
    phase: Phase,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Specifier(Value, jillclimb_operand::Resume),
    With(StringId),
    Attributes(StringId, jillclimb_own_properties::Resume),
}

enum Next {
    Options(Value, Value),
    Attributes(StringId, Value),
    Collected(StringId, Value),
    Request(StringId),
    Step(CallStep<Phase>),
}

impl Next {
    fn specifier(options: Value, step: CallStep<jillclimb_operand::Resume>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Options(value, options)
        } else {
            Self::Step(step.map_resume(|next| Phase::Specifier(options, next)))
        }
    }

    fn with(name: StringId, step: CallStep<()>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Attributes(name, value)
        } else {
            Self::Step(step.map_resume(|()| Phase::With(name)))
        }
    }

    fn entries(name: StringId, step: CallStep<jillclimb_own_properties::Resume>) -> Self {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            Self::Collected(name, value)
        } else {
            Self::Step(step.map_resume(|next| Phase::Attributes(name, next)))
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
    specifier: Value,
    options: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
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
        host, budget, heap, integers, specifier
    ))
    .await?;
    pin!(advance(
        host,
        budget,
        heap,
        promise,
        Next::specifier(options, step)
    ))
    .await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let next = match state.phase {
        Phase::Specifier(options, next) => {
            let step = pin!(jillclimb_operand::resume(
                host, budget, heap, integers, next, result
            ))
            .await?;
            Next::specifier(options, step)
        }
        Phase::With(name) => match result {
            Ok(value) => Next::Attributes(name, value),
            Err(reason) => Next::Step(CallStep::Complete(BuiltinStep::Throw(reason))),
        },
        Phase::Attributes(name, next) => {
            let step = pin!(jillclimb_own_properties::resume(
                host, budget, heap, next, result
            ))
            .await?;
            Next::entries(name, step)
        }
    };
    pin!(advance(host, budget, heap, state.promise, next)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    promise: ObjectId,
    mut next: Next,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let reason = loop {
        budget.charge(host, Resource::Fuel, 1)?;
        next = match next {
            Next::Options(Value::String(name), Value::Undefined)
            | Next::Attributes(name, Value::Undefined) => Next::Request(name),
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
                // HostGetSupportedImportAttributes defaults to the empty list.
                if length == 0 {
                    Next::Request(name)
                } else {
                    Next::invalid()
                }
            }
            Next::Options(..) | Next::Collected(..) => return Err(Fault::InvalidState),
            Next::Request(name) => {
                heap.string(name)?;
                // TODO(anp) Let the embedder authorize individual dynamic loads.
                return Err(Fault::MissingCapability(Capability::ModuleLoader));
            }
            Next::Step(CallStep::Complete(BuiltinStep::Throw(value))) => break value,
            Next::Step(CallStep::Complete(BuiltinStep::Error(kind))) => {
                break pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?;
            }
            Next::Step(step) => return Ok(step.map_resume(|phase| Resume { promise, phase })),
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
