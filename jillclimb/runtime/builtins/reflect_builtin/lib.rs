//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, Set};
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind, Source};
use jillclimb_coerce::PropertyName;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PropertyRead, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_own_properties::{Properties, own_properties};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_proxy_method::Request;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    /// Reflect.apply only passes through the target's completion.
    pub const fn forwards(&self) -> bool {
        matches!(self.0, Phase::Apply)
    }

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
    Apply,
    Return,
    Setter,
    Key {
        target: ObjectId,
        property: Property,
        next: jillclimb_text_primitive::Resume,
    },
    Definition(jillclimb_property_definition::Resume),
    Describe(jillclimb_proxy_descriptor::Resume),
    Proxy(jillclimb_proxy_method::Resume),
    Keys(jillclimb_proxy_keys::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Property {
    Chain(Chain),
    Own(Own),
    Define(Value),
}

#[derive(Clone, Copy, Debug)]
enum Own {
    Delete,
    Describe,
}

enum Operation {
    Intercept(Option<ProxySlots>, Request),
    Key(Property),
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
    let operation = match method {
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
                resume: Resume(Phase::Apply),
            });
        }
        ReflectMethod::Construct => {
            return construct(heap, target, kind, call);
        }
        ReflectMethod::GetPrototypeOf => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                let value = heap.prototype(target)?.map_or(Value::Null, Value::Object);
                return Ok(Complete(Return(value)));
            };
            Operation::Intercept(slots, Request::GetPrototypeOf)
        }
        ReflectMethod::IsExtensible => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                return Ok(Complete(Return(Value::Boolean(heap.extensible(target)?))));
            };
            Operation::Intercept(slots, Request::IsExtensible)
        }
        ReflectMethod::PreventExtensions => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                heap.prevent_extensions(host, budget, target)?;
                return Ok(Complete(Return(Value::Boolean(true))));
            };
            Operation::Intercept(slots, Request::PreventExtensions)
        }
        ReflectMethod::SetPrototypeOf => {
            let prototype = if let Value::Object(id) = call.arg(1) {
                Some(id)
            } else if matches!(call.arg(1), Value::Null) {
                None
            } else {
                return Ok(TYPE_ERROR);
            };
            let ObjectKind::Proxy { slots, .. } = kind else {
                let success = heap.set_prototype(host, budget, target, prototype)?;
                return Ok(Complete(Return(Value::Boolean(success))));
            };
            Operation::Intercept(slots, Request::SetPrototypeOf(prototype))
        }
        ReflectMethod::OwnKeys => {
            if let ObjectKind::Proxy { slots, .. } = kind {
                let Some(slots) = slots else {
                    return Ok(TYPE_ERROR);
                };
                let step = pin!(jillclimb_proxy_keys::begin(host, budget, heap, slots)).await?;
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
        ReflectMethod::Has => Operation::Key(Property::Chain(Chain::Has)),
        ReflectMethod::DeleteProperty => Operation::Key(Property::Own(Own::Delete)),
        ReflectMethod::Get => Operation::Key(Property::Chain(Chain::Get(
            call.args.get(2).copied().unwrap_or(Value::Object(target)),
        ))),
        ReflectMethod::GetOwnPropertyDescriptor => Operation::Key(Property::Own(Own::Describe)),
        ReflectMethod::DefineProperty => Operation::Key(Property::Define(call.arg(2))),
        ReflectMethod::Set => Operation::Key(Property::Chain(Chain::Set {
            value: call.arg(2),
            receiver: call.args.get(3).copied().unwrap_or(Value::Object(target)),
        })),
    };
    match operation {
        Operation::Intercept(slots, request) => {
            pin!(intercept(host, budget, heap, slots, request)).await
        }
        Operation::Key(property) => {
            let step = pin!(jillclimb_text_primitive::begin(
                host,
                budget,
                heap,
                call.arg(1)
            ))
            .await?;
            pin!(apply(host, budget, heap, target, property, step)).await
        }
    }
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
        Ok(jillclimb_proxy_keys::resume(
            host, budget, heap, next, result,
        ))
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
            let step = pin!(jillclimb_proxy_method::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
        }
        Phase::Describe(next) => {
            let step = pin!(jillclimb_proxy_descriptor::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Describe(next))))
        }
        Phase::Apply | Phase::Return => Ok(Complete(Return(value))),
        Phase::Setter => Ok(Complete(Return(Value::Boolean(true)))),
        Phase::Key {
            target,
            property,
            next,
        } => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(apply(host, budget, heap, target, property, step)).await
        }
        Phase::Definition(next) => {
            let step = pin!(jillclimb_property_definition::resume(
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
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Complete(Return(primitive)) = step else {
        return Ok(step.map_resume(|next| {
            Resume(Phase::Key {
                target,
                property,
                next,
            })
        }));
    };
    let mut text = None;
    match property {
        Property::Chain(chain) => {
            let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
            pin!(lookup(host, budget, heap, target, name, chain)).await
        }
        Property::Own(query) => {
            let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
            pin!(own(host, budget, heap, target, name, query)).await
        }
        Property::Define(attributes) => {
            let mut output = Err(Fault::InvalidState);
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_property_definition::define(
                    host, budget, heap, target, primitive, attributes
                )),
                |next| Resume(Phase::Definition(next)),
                &mut output,
            ))
            .await;
            output
        }
    }
}

async fn own<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    name: PropertyName<'_>,
    query: Own,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let PropertyName::Unstored(units) = name
        && !matches!(
            heap.kind(target)?,
            ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
        )
    {
        let own = heap.own_units(host, budget, target, units)?;
        if matches!(query, Own::Delete) {
            // Any configurable own property already has a stored key.
            if own.is_some_and(|d| d.configurable) {
                return Err(Fault::InvalidState);
            }
            return Ok(Complete(Return(Value::Boolean(own.is_none()))));
        }
        let Some(desc) = own else {
            return Ok(Complete(Return(Value::Undefined)));
        };
        let descriptor = pin!(jillclimb_descriptor_value::publish(
            host,
            budget,
            heap,
            desc.into(),
            jillclimb_descriptor_value::Exposure::Guest
        ))
        .await?;
        return Ok(Complete(Return(Value::Object(descriptor))));
    }
    let key = pin!(name.retain(host, budget, heap)).await?;
    match query {
        Own::Delete => {
            if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
                return pin!(intercept(host, budget, heap, slots, Request::Delete(key))).await;
            }
            let success = heap.delete(host, budget, target, key)?;
            Ok(Complete(Return(Value::Boolean(success))))
        }
        Own::Describe => {
            if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
                let step = pin!(jillclimb_proxy_descriptor::begin(
                    host,
                    budget,
                    heap,
                    slots,
                    key,
                    jillclimb_proxy_descriptor::Action::Get
                ))
                .await?;
                return Ok(step.map_resume(|next| Resume(Phase::Describe(next))));
            }
            let result = pin!(jillclimb_descriptor_value::get_own(
                host, budget, heap, target, key
            ))
            .await?;
            Ok(Complete(result))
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
    let step = pin!(jillclimb_proxy_method::begin(
        host, budget, heap, slots, request
    ))
    .await?;
    Ok(step.map_resume(|next| Resume(Phase::Proxy(next))))
}

async fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    name: PropertyName<'_>,
    chain: Chain,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let access = match name {
        PropertyName::Existing(key) => jillclimb_access::select(host, budget, heap, target, key)?,
        PropertyName::Unstored(units) => {
            jillclimb_access::select_named(host, budget, heap, target, units)?
        }
    };
    let own = match access {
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
            if slots.is_none() {
                return Ok(TYPE_ERROR);
            }
            let key = pin!(name.retain(host, budget, heap)).await?;
            return pin!(intercept(host, budget, heap, slots, chain.request(key))).await;
        }
        Selection::Indexed(owner, _) => {
            // A direct indexed operation requires a VM buffer witness.
            // Only restart dispatch if this lookup found a different owner.
            if owner == target {
                return Err(Fault::Unsupported);
            }
            let key = pin!(name.retain(host, budget, heap)).await?;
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
            if let Some(set) = Set::inherited(own) {
                return Ok(if let Set::Setter(callee) = set {
                    CallStep::Call {
                        callee,
                        receiver,
                        args: Arguments::One(value),
                        resume: Resume(Phase::Setter),
                    }
                } else {
                    Complete(Return(Value::Boolean(false)))
                });
            }
            let Value::Object(object) = receiver else {
                return Ok(Complete(Return(Value::Boolean(false))));
            };
            pin!(assign(host, budget, heap, object, name, value)).await
        }
    }
}

async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    name: PropertyName<'_>,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if jillclimb_descriptor_value::requires_dispatch(heap.kind(object)?) {
        let key = pin!(name.retain(host, budget, heap)).await?;
        let step = jillclimb_property_definition::assign(heap, object, key, value)?;
        return Ok(step.map_resume(|next| Resume(Phase::Definition(next))));
    }
    let key = match name {
        PropertyName::Existing(key) => key,
        PropertyName::Unstored(units) => {
            // Any writable own property would already have a stored name.
            let success = pin!(jillclimb_property_definition::install_new(
                host,
                budget,
                heap,
                object,
                units,
                Descriptor::data(value).into(),
            ))
            .await?;
            return Ok(Complete(Return(Value::Boolean(success))));
        }
    };
    let set = jillclimb_access::prepare_descriptor(
        host,
        budget,
        heap,
        None,
        key,
        value,
        Value::Object(object),
    )?;
    let Set::Define { descriptor, .. } = set else {
        return Ok(Complete(Return(Value::Boolean(false))));
    };
    let step = pin!(jillclimb_property_definition::partial(
        host, budget, heap, object, key, descriptor
    ))
    .await?;
    Ok(step.map_resume(|next| Resume(Phase::Definition(next))))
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
