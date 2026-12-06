//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Selection, Set};
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, Call, CallStep, ErrorKind, Source};
use coerce::to_property_key;
use heap::{Heap, HeapHost, ObjectKind, PropertyRead, ProxySlots};
use intrinsic::ReflectMethod;
use own_properties::{Properties, own_properties};
use policy::{Budget, Fault, Resource};
use proxy_method::Request;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    /// An abandoned ownKeys call must release its metered temporary list.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Phase::Keys(next) = self.0 {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Return,
    Setter,
    Key {
        target: ObjectId,
        property: Property,
        next: text_primitive::Resume,
    },
    Definition(property_definition::Resume),
    Describe(proxy_descriptor::Resume),
    Proxy(proxy_method::Resume),
    Keys(proxy_keys::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Property {
    Chain(Chain),
    Delete,
    Describe,
    Define(Value),
}

/// These methods search for a descriptor or interception along the chain.
#[derive(Clone, Copy, Debug)]
enum Chain {
    Has,
    Get(Value),
    Set { value: Value, receiver: Value },
}

impl Chain {
    const fn request(self, key: PropertyKey) -> Request {
        match self {
            Self::Has => Request::Has(key),
            Self::Get(receiver) => Request::Get { key, receiver },
            Self::Set { value, receiver } => Request::Set {
                key,
                value,
                receiver,
            },
        }
    }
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
            if let ObjectKind::Proxy { slots, .. } = kind {
                return pin!(intercept(
                    host,
                    budget,
                    heap,
                    slots,
                    Request::GetPrototypeOf
                ))
                .await;
            }
            let value = heap.prototype(target)?.map_or(Value::Null, Value::Object);
            return Ok(Complete(Return(value)));
        }
        ReflectMethod::IsExtensible => {
            if let ObjectKind::Proxy { slots, .. } = kind {
                return pin!(intercept(host, budget, heap, slots, Request::IsExtensible)).await;
            }
            return Ok(Complete(Return(Value::Boolean(heap.extensible(target)?))));
        }
        ReflectMethod::PreventExtensions => {
            if let ObjectKind::Proxy { slots, .. } = kind {
                return pin!(intercept(
                    host,
                    budget,
                    heap,
                    slots,
                    Request::PreventExtensions
                ))
                .await;
            }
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
            if let ObjectKind::Proxy { slots, .. } = kind {
                return pin!(intercept(
                    host,
                    budget,
                    heap,
                    slots,
                    Request::SetPrototypeOf(prototype)
                ))
                .await;
            }
            let success = heap.set_prototype(host, budget, target, prototype)?;
            return Ok(Complete(Return(Value::Boolean(success))));
        }
        ReflectMethod::OwnKeys => {
            if let ObjectKind::Proxy { slots, .. } = kind {
                let Some(slots) = slots else {
                    return Ok(TYPE_ERROR);
                };
                let step = pin!(proxy_keys::begin(host, budget, heap, slots)).await?;
                return Ok(step.map_resume(|next| Resume(Phase::Keys(next))));
            }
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
        ReflectMethod::Has => Property::Chain(Chain::Has),
        ReflectMethod::DeleteProperty => Property::Delete,
        ReflectMethod::Get => Property::Chain(Chain::Get(
            call.args.get(2).copied().unwrap_or(Value::Object(target)),
        )),
        ReflectMethod::GetOwnPropertyDescriptor => Property::Describe,
        ReflectMethod::DefineProperty => Property::Define(call.arg(2)),
        ReflectMethod::Set => Property::Chain(Chain::Set {
            value: call.arg(2),
            receiver: call.args.get(3).copied().unwrap_or(Value::Object(target)),
        }),
    };
    let step = pin!(text_primitive::begin(host, budget, heap, call.arg(1))).await?;
    pin!(apply(host, budget, heap, target, property, step)).await
}

/// Only guest completions reach this continuation. A setter discards its
/// normal return value, while every thrown value propagates unchanged.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    // Acquire the list guard even if this future is dropped before its first poll.
    let pending = if let Phase::Keys(next) = resume.0 {
        Ok(proxy_keys::resume(host, budget, heap, next, result))
    } else {
        Err((budget, heap))
    };
    async move {
        match pending {
            Ok(keys) => Ok(pin!(keys)
                .await?
                .map_resume(|next| Resume(Phase::Keys(next)))),
            Err((budget, heap)) => pin!(advance(host, budget, heap, resume, result)).await,
        }
    }
}

async fn advance<H>(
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
        Phase::Keys(_) => Err(Fault::InvalidState),
        Phase::Proxy(next) => {
            let step = proxy_method::resume(host, budget, heap, next, Ok(value))?;
            Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
        }
        Phase::Describe(next) => {
            let step = pin!(proxy_descriptor::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Describe(next))))
        }
        Phase::Return => Ok(Complete(Return(value))),
        Phase::Setter => Ok(Complete(Return(Value::Boolean(true)))),
        Phase::Key {
            target,
            property,
            next,
        } => {
            let step = pin!(text_primitive::resume(host, budget, heap, next, Ok(value))).await?;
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
    step: CallStep<text_primitive::Resume>,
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
    match property {
        Property::Chain(chain) => pin!(lookup(host, budget, heap, target, key, chain)).await,
        Property::Delete => {
            if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
                return pin!(intercept(host, budget, heap, slots, Request::Delete(key))).await;
            }
            let success = heap.delete(host, budget, target, key)?;
            Ok(Complete(Return(Value::Boolean(success))))
        }
        Property::Describe => {
            if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
                let step = pin!(proxy_descriptor::begin(
                    host,
                    budget,
                    heap,
                    slots,
                    key,
                    proxy_descriptor::Action::Get
                ))
                .await?;
                return Ok(step.map_resume(|next| Resume(Phase::Describe(next))));
            }
            let result = pin!(descriptor_value::get_own(host, budget, heap, target, key)).await?;
            Ok(Complete(result))
        }
        Property::Define(attributes) => {
            let step = pin!(property_definition::define(
                host, budget, heap, target, key, attributes
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Definition(next))))
        }
    }
}

async fn intercept<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: Option<ProxySlots>,
    request: Request,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(proxy_method::begin(host, budget, heap, slots, request)).await?;
    Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
}

async fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    key: PropertyKey,
    chain: Chain,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let own = match access::select(host, budget, heap, target, key)? {
        // A namespace rejects every [[Set]], including an absent inherited
        // key. [[HasProperty]] does not read an uninitialized export.
        Selection::Namespace(_) if matches!(chain, Chain::Set { .. }) => {
            return Ok(Complete(Return(Value::Boolean(false))));
        }
        Selection::Namespace(PropertyRead::Uninitialized) => {
            return Ok(Complete(if matches!(chain, Chain::Has) {
                Return(Value::Boolean(true))
            } else {
                Error(ErrorKind::Reference)
            }));
        }
        Selection::Absent | Selection::Namespace(PropertyRead::Absent) => None,
        Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => Some(desc),
        Selection::Proxy(owner) => {
            let ObjectKind::Proxy { slots, .. } = heap.kind(owner)? else {
                return Err(Fault::InvalidState);
            };
            return pin!(intercept(host, budget, heap, slots, chain.request(key))).await;
        }
        Selection::Indexed(owner, _) => {
            // A direct indexed operation requires a VM buffer witness.
            // Only restart dispatch if this lookup found a different owner.
            if owner == target {
                return Err(Fault::Unsupported);
            }
            return chain
                .request(key)
                .forward(heap, owner, Resume(Phase::Return));
        }
    };
    match chain {
        Chain::Has => Ok(Complete(Return(Value::Boolean(own.is_some())))),
        Chain::Get(receiver) => {
            let get = own.map_or(Get::Value(Value::Undefined), Get::from_descriptor);
            Ok(match get {
                Get::Value(value) => Complete(Return(value)),
                Get::Getter(callee) => CallStep::Call {
                    callee,
                    receiver,
                    args: Arguments::None,
                    resume: Resume(Phase::Return),
                },
            })
        }
        Chain::Set { value, receiver } => {
            let set = if let Some(step) = Set::inherited(own) {
                step
            } else if let Value::Object(object) = receiver
                && descriptor_value::requires_dispatch(heap.kind(object)?)
            {
                let step = property_definition::assign(heap, object, key, value)?;
                return Ok(step.map_resume(|next| Resume(Phase::Definition(next))));
            } else {
                access::prepare_descriptor(host, budget, heap, None, key, value, receiver)?
            };
            match set {
                Set::Reject => Ok(Complete(Return(Value::Boolean(false)))),
                Set::Setter(callee) => Ok(CallStep::Call {
                    callee,
                    receiver,
                    args: Arguments::One(value),
                    resume: Resume(Phase::Setter),
                }),
                Set::Define {
                    object, descriptor, ..
                } => {
                    let step = pin!(property_definition::partial(
                        host, budget, heap, object, key, descriptor
                    ))
                    .await?;
                    Ok(step.map_resume(|next| Resume(Phase::Definition(next))))
                }
            }
        }
    }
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
