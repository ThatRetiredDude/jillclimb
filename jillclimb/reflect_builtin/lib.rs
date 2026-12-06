//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::{Get, Selection, Set};
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, Call, CallStep, ErrorKind, Source};
use coerce::{Text, to_property_key};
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
    Own(Own),
}

#[derive(Clone, Copy, Debug)]
enum Own {
    Delete,
    Describe,
    Define(Value),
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

/// The spelling of a primitive without an interned key. An ordinary read
/// only needs these units, even when it finds a virtual string property.
#[derive(Clone, Copy)]
enum Name<'a> {
    Existing(PropertyKey),
    Unstored(&'a [u16]),
}

impl Name<'_> {
    async fn retain<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<PropertyKey, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Existing(key) => Ok(key),
            Self::Unstored(units) => {
                pin!(heap.reserve(host, budget, 1, units.len())).await?;
                Ok(PropertyKey::String(heap.intern(host, budget, units)?))
            }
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
                resume: Resume(Phase::Return),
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
        ReflectMethod::Has => Operation::Key(Property::Chain(Chain::Has)),
        ReflectMethod::DeleteProperty => Operation::Key(Property::Own(Own::Delete)),
        ReflectMethod::Get => Operation::Key(Property::Chain(Chain::Get(
            call.args.get(2).copied().unwrap_or(Value::Object(target)),
        ))),
        ReflectMethod::GetOwnPropertyDescriptor => Operation::Key(Property::Own(Own::Describe)),
        ReflectMethod::DefineProperty => Operation::Key(Property::Own(Own::Define(call.arg(2)))),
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
            let step = pin!(text_primitive::begin(host, budget, heap, call.arg(1))).await?;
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
    let text;
    let name = if matches!(name, Value::String(_) | Value::Symbol(_)) {
        Name::Existing(pin!(to_property_key(host, budget, heap, name)).await?)
    } else {
        budget.charge(host, Resource::Fuel, 1)?;
        text = Text::new(name)?.ok_or(Fault::InvalidState)?;
        let spelling = text.inline().ok_or(Fault::InvalidState)?;
        match heap.find(host, budget, spelling)? {
            Some(id) => Name::Existing(PropertyKey::String(id)),
            None => Name::Unstored(spelling),
        }
    };
    match property {
        Property::Chain(chain) => pin!(lookup(host, budget, heap, target, name, chain)).await,
        Property::Own(query) => pin!(own(host, budget, heap, target, name, query)).await,
    }
}

async fn own<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    name: Name<'_>,
    query: Own,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Name::Unstored(units) = name
        && matches!(query, Own::Describe | Own::Delete)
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
        let descriptor = pin!(descriptor_value::publish(
            host,
            budget,
            heap,
            desc.into(),
            descriptor_value::Exposure::Guest
        ))
        .await?;
        return Ok(Complete(Return(Value::Object(descriptor))));
    }
    if let Own::Define(attributes) = query
        && !matches!(attributes, Value::Object(_))
    {
        return Ok(TYPE_ERROR);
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
        Own::Define(attributes) => {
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
    name: Name<'_>,
    chain: Chain,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let access = match name {
        Name::Existing(key) => access::select(host, budget, heap, target, key)?,
        Name::Unstored(units) => access::select_named(host, budget, heap, target, units)?,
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
    name: Name<'_>,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if descriptor_value::requires_dispatch(heap.kind(object)?) {
        let key = pin!(name.retain(host, budget, heap)).await?;
        let step = property_definition::assign(heap, object, key, value)?;
        return Ok(step.map_resume(|next| Resume(Phase::Definition(next))));
    }
    let key = match name {
        Name::Existing(key) => key,
        Name::Unstored(units) => {
            // Primitive spellings cannot be "length". An ordinary write
            // and its new name can therefore be committed in one batch.
            if !heap.extensible(object)? {
                return Ok(Complete(Return(Value::Boolean(false))));
            }
            pin!(heap.reserve(host, budget, 2, units.len())).await?;
            let mut batch = heap.batch();
            let key = PropertyKey::String(batch.intern(host, budget, units)?);
            let set = access::prepare_descriptor(
                host,
                budget,
                &batch,
                None,
                key,
                value,
                Value::Object(object),
            )?;
            let Set::Define { descriptor, .. } = set else {
                return Ok(Complete(Return(Value::Boolean(false))));
            };
            let success = batch.commit_define(host, budget, object, key, descriptor)?;
            return Ok(Complete(Return(Value::Boolean(success))));
        }
    };
    let set =
        access::prepare_descriptor(host, budget, heap, None, key, value, Value::Object(object))?;
    let Set::Define { descriptor, .. } = set else {
        return Ok(Complete(Return(Value::Boolean(false))));
    };
    let step = pin!(property_definition::partial(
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
