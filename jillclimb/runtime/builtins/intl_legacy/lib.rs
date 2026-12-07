//! ECMA-402's optional date and number formatter constructor mode.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_descriptor_value::Definition;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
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

#[derive(Clone, Copy, Debug)]
pub enum Request {
    /// The new formatter already has all its internal slots.
    Chain(ObjectId),
    Unwrap(Access),
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// The caller must check the selected object's internal slots exactly once.
    Receiver(Access, ObjectId),
    Invoke(CallStep<Resume>),
    Define(Fallback),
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
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Instance(Request, ObjectId, jillclimb_instanceof::Resume),
    Read(Access),
    Define(ObjectId),
}

/// The only write in legacy construction is the final own property.
/// An exotic receiver must validate the trap's result before returning.
#[derive(Clone, Copy, Debug)]
pub struct Fallback {
    receiver: ObjectId,
    key: PropertyKey,
    created: ObjectId,
}

impl Fallback {
    pub async fn define<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Self {
            receiver,
            key,
            created,
        } = self;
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
            return pin!(jillclimb_descriptor_value::request(
                host,
                budget,
                heap,
                receiver,
                key,
                update,
                Resume(Next::Define(receiver))
            ))
            .await;
        }
        Ok(
            match pin!(jillclimb_descriptor_value::apply(
                host, budget, heap, receiver, key, update
            ))
            .await?
            {
                Definition::Applied => {
                    CallStep::Complete(BuiltinStep::Return(Value::Object(receiver)))
                }
                Definition::Rejected => TYPE_ERROR,
                Definition::Error(error) => CallStep::Complete(BuiltinStep::Error(error)),
            },
        )
    }
}

/// Consult the original constructor after initialization. Its public
/// `Symbol.hasInstance` method is irrelevant to `OrdinaryHasInstance`.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    formatter: Formatter,
    call: Call<'_>,
    request: Request,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if let Request::Chain(id) = request
        && (call.new_target.is_some() || !matches!(call.receiver, Value::Object(_)))
    {
        return Ok(Step::returned(id));
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE);
    };
    if let Request::Unwrap(access) = request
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
    let step = jillclimb_instanceof::ordinary(host, budget, heap, ctor, call.receiver)?;
    checked(host, budget, heap, id, request, step)
}

/// The caller propagates throws before resuming these normal completions.
pub fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    next: Resume,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(value)?;
    match next.0 {
        Next::Instance(request, id, next) => {
            let step = jillclimb_instanceof::resume(host, budget, heap, next, Ok(value))?;
            checked(host, budget, heap, id, request, step)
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

fn checked<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    request: Request,
    step: CallStep<jillclimb_instanceof::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Invoke(step.map_resume(|next| {
            Resume(Next::Instance(request, receiver, next))
        })));
    };
    let Value::Boolean(matches) = value else {
        return Err(Fault::InvalidState);
    };
    if !matches {
        return Ok(match request {
            Request::Chain(created) => Step::returned(created),
            Request::Unwrap(_) => TYPE,
        });
    }
    let ObjectKind::Intl { fallback } = heap.kind(heap.intrinsic(Intrinsic::Intl)?)? else {
        return Err(Fault::InvalidState);
    };
    let key = PropertyKey::Symbol(fallback);
    match request {
        Request::Chain(created) => Ok(Step::Define(Fallback {
            receiver,
            key,
            created,
        })),
        Request::Unwrap(access) => {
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
            Ok(Step::Invoke(
                step.map_resume(|()| Resume(Next::Read(access))),
            ))
        }
    }
}
