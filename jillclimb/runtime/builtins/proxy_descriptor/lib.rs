//! Proxy `[[GetOwnProperty]]` and `[[DefineOwnProperty]]`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::Exposure;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_proxy_trap::{Method, reflect};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const ABSENT: CallStep<Resume> = Complete(Return(Value::Undefined));

/// The caller converts the key and any descriptor before checking revocation.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Get,
    Define(Partial),
}

impl Action {
    const fn method(self) -> ReflectMethod {
        match self {
            Self::Get => ReflectMethod::GetOwnPropertyDescriptor,
            Self::Define(_) => ReflectMethod::DefineProperty,
        }
    }

    async fn invoke<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        slots: ProxySlots,
        key: PropertyKey,
        trap: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(slots.target);
        let callee = match jillclimb_proxy_trap::method(heap, trap)? {
            Method::Invalid => return Ok(TYPE_ERROR),
            Method::Absent => {
                let next = Resume(Phase::Forward);
                return if let Self::Define(update) = self {
                    pin!(jillclimb_descriptor_value::request(
                        host,
                        budget,
                        heap,
                        slots.target,
                        key,
                        update,
                        next
                    ))
                    .await
                } else {
                    reflect(
                        heap,
                        self.method(),
                        Arguments::Two([target, key.value()]),
                        next,
                    )
                };
            }
            Method::Trap(callee) => callee,
        };
        let args = if let Self::Define(update) = self {
            let object = pin!(jillclimb_descriptor_value::publish(
                host,
                budget,
                heap,
                update,
                Exposure::Guest
            ))
            .await?;
            Arguments::Three([target, key.value(), Value::Object(object)])
        } else {
            Arguments::Two([target, key.value()])
        };
        Ok(CallStep::Call {
            callee,
            receiver: Value::Object(slots.handler),
            args,
            // Mutating the guest descriptor cannot change the original request.
            resume: Resume(Phase::Result(slots.target, key, self)),
        })
    }

    async fn result<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        target: ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let answer = match self {
            Self::Get => match value {
                Value::Undefined => Answer::Absent,
                Value::Object(id) => Answer::Reported(id),
                Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => return Ok(TYPE_ERROR),
            },
            Self::Define(update) => {
                if !jillclimb_coerce::to_boolean(heap, value)? {
                    return Ok(Complete(Return(Value::Boolean(false))));
                }
                Answer::Defined(update)
            }
        };
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(target)?) {
            return reflect(
                heap,
                ReflectMethod::GetOwnPropertyDescriptor,
                Arguments::Two([Value::Object(target), key.value()]),
                Resume(Phase::Own(target, answer)),
            );
        }
        let current = heap.own(host, budget, target, key)?;
        pin!(answer.inspect(host, budget, heap, target, current)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup(ProxySlots, PropertyKey, Action),
    Forward,
    Result(ObjectId, PropertyKey, Action),
    Own(ObjectId, Answer),
    Extensible(Option<Descriptor>, Answer),
    Attributes(Check, jillclimb_descriptor_read::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    Absent,
    Reported(ObjectId),
    Defined(Partial),
}

impl Answer {
    async fn inspect<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        target: ObjectId,
        current: Option<Descriptor>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(self, Self::Absent) {
            let Some(descriptor) = current else {
                return Ok(ABSENT);
            };
            if !descriptor.configurable {
                return Ok(TYPE_ERROR);
            }
        }
        if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
            return reflect(
                heap,
                ReflectMethod::IsExtensible,
                Arguments::One(Value::Object(target)),
                Resume(Phase::Extensible(current, self)),
            );
        }
        let check = Check {
            current,
            extensible: heap.extensible(target)?,
        };
        pin!(self.finish(host, budget, heap, check)).await
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        check: Check,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Absent => Ok(if check.extensible { ABSENT } else { TYPE_ERROR }),
            Self::Defined(update) => Ok(if check.compatible(update)? {
                Complete(Return(Value::Boolean(true)))
            } else {
                TYPE_ERROR
            }),
            Self::Reported(id) => {
                let read = jillclimb_descriptor_read::read(host, budget, heap, id)?;
                pin!(check.attributes(host, budget, heap, read)).await
            }
        }
    }
}

/// Both facts are captured after the trap, before any effects while
/// converting the reported object with `ToPropertyDescriptor`.
#[derive(Clone, Copy, Debug)]
struct Check {
    current: Option<Descriptor>,
    extensible: bool,
}

impl Check {
    fn compatible<E>(self, update: Partial) -> Result<bool, Fault<E>> {
        if update
            .apply(self.current, self.extensible, |a, b| Ok(a.same_value(b)))?
            .is_none()
        {
            return Ok(false);
        }
        let Some(Descriptor {
            configurable: false,
            kind,
            ..
        }) = self.current
        else {
            return Ok(update.configurable != Some(false));
        };
        Ok(!matches!(
            (kind, update.change),
            (
                Kind::Data { writable: true, .. },
                Change::Data {
                    writable: Some(false),
                    ..
                }
            )
        ))
    }

    async fn attributes<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        read: Read,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match read {
            Read::Invalid => Ok(TYPE_ERROR),
            Read::Intercept(next) => {
                let step = pin!(next.intercept(host, budget, heap)).await?;
                Ok(step.map_resume(|next| Resume(Phase::Attributes(self, next))))
            }
            Read::Getter {
                callee,
                receiver,
                resume,
            } => Ok(CallStep::Call {
                callee,
                receiver: Value::Object(receiver),
                args: Arguments::None,
                resume: Resume(Phase::Attributes(self, resume)),
            }),
            Read::Complete(update) => {
                let full = update.complete().into();
                if !self.compatible(full)? {
                    return Ok(TYPE_ERROR);
                }
                let id = pin!(jillclimb_descriptor_value::publish(
                    host,
                    budget,
                    heap,
                    full,
                    Exposure::Guest
                ))
                .await?;
                Ok(Complete(Return(Value::Object(id))))
            }
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: Option<ProxySlots>,
    key: PropertyKey,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(slots) = slots else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(jillclimb_proxy_trap::lookup(
        host,
        budget,
        heap,
        slots,
        action.method()
    ))
    .await?;
    if let Complete(Return(value)) = step {
        pin!(action.invoke(host, budget, heap, slots, key, value)).await
    } else {
        Ok(step.map_resume(|()| Resume(Phase::Lookup(slots, key, action))))
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    match next.0 {
        Phase::Lookup(slots, key, action) => {
            pin!(action.invoke(host, budget, heap, slots, key, value)).await
        }
        Phase::Forward => Ok(Complete(Return(value))),
        Phase::Result(target, key, action) => {
            pin!(action.result(host, budget, heap, target, key, value)).await
        }
        Phase::Own(target, answer) => {
            let current = jillclimb_proxy_trap::descriptor(host, budget, heap, value)?;
            pin!(answer.inspect(host, budget, heap, target, current)).await
        }
        Phase::Extensible(current, answer) => {
            let Value::Boolean(extensible) = value else {
                return Err(Fault::InvalidState);
            };
            pin!(answer.finish(
                host,
                budget,
                heap,
                Check {
                    current,
                    extensible
                }
            ))
            .await
        }
        Phase::Attributes(check, next) => {
            let read = next.read(host, budget, heap, value)?;
            pin!(check.attributes(host, budget, heap, read)).await
        }
    }
}
