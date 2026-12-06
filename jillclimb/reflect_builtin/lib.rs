//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Set};
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, Call, CallStep, ErrorKind, Source};
use coerce::to_property_key;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::ReflectMethod;
use own_properties::{Properties, own_properties};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Return,
    Setter,
    Key {
        target: ObjectId,
        property: Property,
        next: primitive::Resume,
    },
    Definition(property_definition::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Property {
    Has,
    Delete,
    Get(Value),
    Describe,
    Define(Value),
    Set { value: Value, receiver: Value },
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ReflectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    // All Reflect methods require an object. Do this before any key,
    // descriptor, or arguments-list coercion.
    let Value::Object(target) = call.arg(0) else {
        return Ok(TYPE_ERROR);
    };
    let kind = heap.kind(target)?;
    let property = match method {
        ReflectMethod::Apply => {
            if !kind.is_callable() {
                return Ok(TYPE_ERROR);
            }
            let Value::Object(list) = call.arg(2) else {
                return Ok(TYPE_ERROR);
            };
            return Ok(CallStep::Forward {
                callee: target,
                receiver: call.arg(1),
                new_target: None,
                args: Source::ArrayLike(list),
                resume: Resume(Phase::Return),
            });
        }
        ReflectMethod::Construct => {
            return construct(heap, target, kind, call);
        }
        ReflectMethod::GetPrototypeOf => {
            let value = heap.prototype(target)?.map_or(Value::Null, Value::Object);
            return Ok(Complete(Return(value)));
        }
        ReflectMethod::IsExtensible => {
            return Ok(Complete(Return(Value::Boolean(heap.extensible(target)?))));
        }
        ReflectMethod::PreventExtensions => {
            heap.prevent_extensions(host, budget, target)?;
            return Ok(Complete(Return(Value::Boolean(true))));
        }
        ReflectMethod::SetPrototypeOf => {
            let prototype = if let Value::Object(id) = call.arg(1) {
                Some(id)
            } else if matches!(call.arg(1), Value::Null) {
                None
            } else {
                return Ok(TYPE_ERROR);
            };
            let success = heap.set_prototype(host, budget, target, prototype)?;
            return Ok(Complete(Return(Value::Boolean(success))));
        }
        ReflectMethod::OwnKeys => {
            let result = pin!(own_properties(
                host,
                budget,
                heap,
                Value::Object(target),
                Properties::AllKeys,
            ))
            .await?;
            return Ok(Complete(result));
        }
        ReflectMethod::Has => Property::Has,
        ReflectMethod::DeleteProperty => Property::Delete,
        ReflectMethod::Get => {
            Property::Get(call.args.get(2).copied().unwrap_or(Value::Object(target)))
        }
        ReflectMethod::GetOwnPropertyDescriptor => Property::Describe,
        ReflectMethod::DefineProperty => Property::Define(call.arg(2)),
        ReflectMethod::Set => Property::Set {
            value: call.arg(2),
            receiver: call.args.get(3).copied().unwrap_or(Value::Object(target)),
        },
    };
    let step = pin!(primitive::begin(
        host,
        budget,
        heap,
        call.arg(1),
        Hint::String
    ))
    .await?;
    pin!(apply(host, budget, heap, target, property, step)).await
}

/// Only guest completions reach this continuation. A setter discards its
/// normal return value, while every thrown value propagates unchanged.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(value) => return Ok(Complete(Throw(value))),
    };
    match resume.0 {
        Phase::Return => Ok(Complete(Return(value))),
        Phase::Setter => Ok(Complete(Return(Value::Boolean(true)))),
        Phase::Key {
            target,
            property,
            next,
        } => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(apply(host, budget, heap, target, property, step)).await
        }
        Phase::Definition(next) => {
            let step = pin!(property_definition::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Definition(next))))
        }
    }
}

async fn apply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    property: Property,
    step: CallStep<primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Complete(Return(name)) = step else {
        return Ok(step.map_resume(|next| {
            Resume(Phase::Key {
                target,
                property,
                next,
            })
        }));
    };
    let key = pin!(to_property_key(host, budget, heap, name)).await?;
    let value = match property {
        Property::Has => Value::Boolean(heap.lookup(host, budget, target, key)?.is_some()),
        Property::Delete => Value::Boolean(heap.delete(host, budget, target, key)?),
        Property::Get(receiver) => match access::get(host, budget, heap, target, key)? {
            Get::Value(value) => value,
            Get::Getter(callee) => {
                return Ok(CallStep::Call {
                    callee,
                    receiver,
                    args: Arguments::None,
                    resume: Resume(Phase::Return),
                });
            }
        },
        Property::Describe => {
            pin!(descriptor_value::get_own(host, budget, heap, target, key)).await?
        }
        Property::Define(attributes) => {
            let step = pin!(property_definition::define(
                host, budget, heap, target, key, attributes
            ))
            .await?;
            return Ok(step.map_resume(|next| Resume(Phase::Definition(next))));
        }
        Property::Set { value, receiver } => {
            match access::prepare_set(host, budget, heap, target, key, value, receiver)? {
                Set::Reject => Value::Boolean(false),
                Set::Setter(callee) => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver,
                        args: Arguments::One(value),
                        resume: Resume(Phase::Setter),
                    });
                }
                Set::Define {
                    object, descriptor, ..
                } => {
                    let step = pin!(property_definition::partial(
                        host, budget, heap, object, key, descriptor
                    ))
                    .await?;
                    return Ok(step.map_resume(|next| Resume(Phase::Definition(next))));
                }
            }
        }
    };
    Ok(Complete(Return(value)))
}

fn construct<H>(
    heap: &Heap<H>,
    target: ObjectId,
    kind: ObjectKind,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(new_target) = call.args.get(2).copied().unwrap_or(Value::Object(target))
    else {
        return Ok(TYPE_ERROR);
    };
    // The VM checks the guest function metadata of both objects before
    // observing the list, which can have getters.
    for constructor in [kind, heap.kind(new_target)?] {
        if !constructor.is_callable()
            || matches!(constructor, ObjectKind::Builtin(builtin) if !builtin.is_constructor())
            || matches!(constructor, ObjectKind::PromiseFunction(_))
        {
            return Ok(TYPE_ERROR);
        }
    }
    let Value::Object(list) = call.arg(1) else {
        return Ok(TYPE_ERROR);
    };
    Ok(CallStep::Forward {
        callee: target,
        receiver: Value::Undefined,
        new_target: Some(new_target),
        args: Source::ArrayLike(list),
        resume: Resume(Phase::Return),
    })
}
