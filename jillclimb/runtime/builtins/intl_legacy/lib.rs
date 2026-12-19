//! ECMA-402's optional date and number formatter constructor mode.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const TYPE: Step = Step::Invoke(TYPE_ERROR);

/// The two constructors covered by this normative optional mode.
#[derive(Clone, Copy, Debug)]
pub enum Formatter {
    DateTime,
    Number,
}

/// Only these operations may unwrap an unbranded receiver.
#[derive(Clone, Copy, Debug)]
pub enum Access {
    Format,
    ResolvedOptions,
}

/// Only an ordinary call with an object receiver can chain the formatter.
/// Test membership in the prototype chain after option getters have run.
#[derive(Clone, Copy, Debug)]
pub struct ChainReceiver(Option<ObjectId>);

impl ChainReceiver {
    pub const fn new(call: Call<'_>) -> Self {
        if let (None, Value::Object(id)) = (call.new_target, call.receiver) {
            Self(Some(id))
        } else {
            Self(None)
        }
    }
}

pub enum Request {
    Chain(ChainReceiver, ObjectId),
    Unwrap(Access, Value),
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// The new formatter already has all its internal slots.
    Chain(ObjectId),
    Unwrap(Access),
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// The caller must check the selected object's internal slots exactly once.
    Receiver(Access, ObjectId),
    Invoke(CallStep<Resume>),
}

impl Step {
    const fn returned(id: ObjectId) -> Self {
        Self::Invoke(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))
    }

    const fn receiver(access: Access, value: Value) -> Self {
        if let Value::Object(id) = value {
            Self::Receiver(access, id)
        } else {
            TYPE
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Instance(Action, ObjectId, jillclimb_instanceof::Resume),
    Read(Access),
    Define(ObjectId),
}

/// Consult the original constructor after initialization. Its public
/// `Symbol.hasInstance` method is irrelevant to `OrdinaryHasInstance`.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: Formatter,
    request: Request,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge(host, Resource::Fuel, 1)?;
    let (id, request) = match request {
        Request::Chain(ChainReceiver(None), created) => return Ok(Step::returned(created)),
        Request::Chain(ChainReceiver(Some(receiver)), created) => {
            (receiver, Action::Chain(created))
        }
        Request::Unwrap(access, Value::Object(receiver)) => (receiver, Action::Unwrap(access)),
        Request::Unwrap(..) => return Ok(TYPE),
    };
    if let Action::Unwrap(access) = request
        && matches!(
            (formatter, heap.kind(id)?),
            (Formatter::DateTime, ObjectKind::DateTimeFormat { .. })
                | (Formatter::Number, ObjectKind::NumberFormat { .. })
        )
    {
        return Ok(Step::Receiver(access, id));
    }
    let constructor = match formatter {
        Formatter::DateTime => Intrinsic::DateTimeFormat,
        Formatter::Number => Intrinsic::NumberFormat,
    };
    let ctor = Value::Object(heap.intrinsic(constructor)?);
    let step = pin!(jillclimb_instanceof::ordinary(
        host,
        budget,
        heap,
        ctor,
        Value::Object(id)
    ))
    .await?;
    pin!(checked(host, budget, heap, id, request, step)).await
}

/// The caller propagates throws before resuming these normal completions.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = next.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(value)?;
    match next {
        Next::Instance(request, id, next) => {
            let step = pin!(jillclimb_instanceof::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(checked(host, budget, heap, id, request, step)).await
        }
        Next::Read(access) => Ok(Step::receiver(access, value)),
        Next::Define(receiver) => {
            let Value::Boolean(applied) = value else {
                return Err(Fault::InvalidState);
            };
            Ok(if applied {
                Step::returned(receiver)
            } else {
                TYPE
            })
        }
    }
}

async fn checked<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    request: Action,
    step: CallStep<jillclimb_instanceof::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return park(
            heap,
            step.map_resume(|next| Next::Instance(request, receiver, next)),
        );
    };
    let Value::Boolean(matches) = value else {
        return Err(Fault::InvalidState);
    };
    if !matches {
        return Ok(match request {
            Action::Chain(created) => Step::returned(created),
            Action::Unwrap(_) => TYPE,
        });
    }
    let ObjectKind::Intl { fallback } = heap.kind(heap.intrinsic(Intrinsic::Intl)?)? else {
        return Err(Fault::InvalidState);
    };
    let key = PropertyKey::Symbol(fallback);
    match request {
        Action::Chain(created) => {
            // Keep the permanent write under the borrow that selected the
            // receiver and fallback symbol. Only a guest call releases it.
            let update = Descriptor {
                configurable: false,
                enumerable: false,
                kind: Kind::Data {
                    value: Value::Object(created),
                    writable: false,
                },
            }
            .into();
            if jillclimb_descriptor_value::requires_dispatch(heap.kind(receiver)?) {
                let step = pin!(jillclimb_descriptor_value::request(
                    host,
                    budget,
                    heap,
                    receiver,
                    key,
                    update,
                    ()
                ))
                .await?;
                return park(heap, step.map_resume(|()| Next::Define(receiver)));
            }
            let result = pin!(jillclimb_descriptor_value::apply(
                host, budget, heap, receiver, key, update
            ))
            .await?;
            Ok(Step::Invoke(CallStep::Complete(
                result.required(Value::Object(receiver)),
            )))
        }
        Action::Unwrap(access) => {
            let step = jillclimb_proxy_trap::read_key(
                host,
                budget,
                heap,
                receiver,
                key,
                Value::Object(receiver),
            )?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                return Ok(Step::receiver(access, value));
            }
            park(heap, step.map_resume(|()| Next::Read(access)))
        }
    }
}

fn park<H>(heap: &mut Heap<H>, step: CallStep<Next>) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = match step {
        CallStep::Complete(result) => return Ok(Step::Invoke(CallStep::Complete(result))),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = Resume(heap.suspend_getter(next)?);
    Ok(Step::Invoke(step.map_resume(|_| pending)))
}
