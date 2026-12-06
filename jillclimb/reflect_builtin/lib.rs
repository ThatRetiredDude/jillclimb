//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Set};
use call::BuiltinStep::{Error, Return};
use call::CallStep::Complete;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use coerce::to_property_key;
use descriptor_value::{Definition, normalize_length};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::ReflectMethod;
use own_properties::{Properties, own_properties};
use policy::{Budget, Fault};
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Return,
    Setter,
}

impl Resume {
    /// Only guest completions reach this continuation. A setter's normal
    /// return value is discarded, but its thrown value propagates unchanged.
    pub const fn finish(self, result: Result<Value, Value>) -> BuiltinStep {
        match result {
            Ok(value) => match self {
                Self::Return => Return(value),
                Self::Setter => Return(Value::Boolean(true)),
            },
            Err(value) => BuiltinStep::Throw(value),
        }
    }
}

enum Property {
    Has,
    Delete,
    Get,
    Describe,
    Define,
    Set,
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
                resume: Resume::Return,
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
        ReflectMethod::Get => Property::Get,
        ReflectMethod::GetOwnPropertyDescriptor => Property::Describe,
        ReflectMethod::DefineProperty => Property::Define,
        ReflectMethod::Set => Property::Set,
    };
    let key = pin!(to_property_key(host, budget, heap, call.arg(1))).await?;
    let value = match property {
        Property::Has => Value::Boolean(heap.lookup(host, budget, target, key)?.is_some()),
        Property::Delete => Value::Boolean(heap.delete(host, budget, target, key)?),
        Property::Get => match access::get(host, budget, heap, target, key)? {
            Get::Value(value) => value,
            Get::Getter(callee) => {
                return Ok(CallStep::Call {
                    callee,
                    receiver: call.args.get(2).copied().unwrap_or(Value::Object(target)),
                    args: Arguments::None,
                    resume: Resume::Return,
                });
            }
        },
        Property::Describe => {
            pin!(descriptor_value::get_own(host, budget, heap, target, key)).await?
        }
        Property::Define => {
            match pin!(descriptor_value::define(
                host,
                budget,
                heap,
                target,
                key,
                call.arg(2)
            ))
            .await?
            {
                Definition::Applied => Value::Boolean(true),
                Definition::Rejected => Value::Boolean(false),
                Definition::Error(error) => return Ok(Complete(Error(error))),
            }
        }
        Property::Set => {
            let receiver = call.args.get(3).copied().unwrap_or(Value::Object(target));
            let value = call.arg(2);
            match access::prepare_set(host, budget, heap, target, key, value, receiver)? {
                Set::Reject => Value::Boolean(false),
                Set::Setter(callee) => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver,
                        args: Arguments::One(value),
                        resume: Resume::Setter,
                    });
                }
                Set::Define {
                    object,
                    mut descriptor,
                    create,
                } => {
                    if let Some(error) =
                        normalize_length(host, budget, heap, object, key, &mut descriptor)?
                    {
                        return Ok(Complete(Error(error)));
                    }
                    if create {
                        pin!(heap.reserve(host, budget, 1, 0)).await?;
                    }
                    Value::Boolean(heap.define(host, budget, object, key, descriptor)?)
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
        resume: Resume::Return,
    })
}
