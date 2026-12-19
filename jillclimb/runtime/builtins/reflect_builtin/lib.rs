//! Reflect passes through internal method results. A rejected mutation
//! normally returns false, while a failed conversion still throws.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, Set};
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_coerce::PropertyName;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, PropertyRead, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_scope::{KeyOwner, Retained};
use jillclimb_own_properties::{Properties, own_properties};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::Descriptor;
use jillclimb_proxy_method::Request;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Saved);

impl Resume {
    fn guest<H>(heap: &mut Heap<H>, phase: Phase) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self(Saved::Guest(heap.suspend_getter(())?, phase)))
    }

    /// Reflect.apply only passes through the target's completion.
    pub const fn forwards(&self) -> bool {
        matches!(self.0, Saved::Guest(_, Phase::Apply))
    }

    /// An abandoned ownKeys call must release its metered temporary list.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        match &self.0 {
            Saved::Keys(next) => next.retained(),
            Saved::Guest(owner, _) => Retained::pending(*owner),
        }
    }
}

/// Key collection acquires its own cleanup guard before first poll. Other
/// guest calls retain only the heap that owns the requested operation.
#[derive(Clone, Copy, Debug)]
enum Saved {
    Keys(jillclimb_proxy_keys::Resume),
    Guest(PendingGetter<()>, Phase),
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
    heap.check_payer(budget)?;
    if let Err(stop) = budget.poll(host) {
        return Err(stop.fault());
    }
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
                resume: Resume::guest(heap, Phase::Apply)?,
            });
        }
        ReflectMethod::Construct => {
            return construct(heap, target, kind, call);
        }
        ReflectMethod::GetPrototypeOf => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                return heap
                    .prototype(target)
                    .map(|id| Complete(Return(id.map_or(Value::Null, Value::Object))));
            };
            Operation::Intercept(slots, Request::GetPrototypeOf)
        }
        ReflectMethod::IsExtensible => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                return heap.extensible(target).map(boolean);
            };
            Operation::Intercept(slots, Request::IsExtensible)
        }
        ReflectMethod::PreventExtensions => {
            let ObjectKind::Proxy { slots, .. } = kind else {
                return heap
                    .prevent_extensions(host, budget, target)
                    .map(|()| boolean(true));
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
                return heap
                    .set_prototype(host, budget, target, prototype)
                    .map(boolean);
            };
            Operation::Intercept(slots, Request::SetPrototypeOf(prototype))
        }
        ReflectMethod::OwnKeys => {
            if let ObjectKind::Proxy { slots, .. } = kind {
                let Some(slots) = slots else {
                    return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
                };
                return pin!(jillclimb_proxy_keys::begin(host, budget, heap, slots))
                    .await
                    .map(|step| step.map_resume(|next| Resume(Saved::Keys(next))));
            }
            return pin!(own_properties(
                host,
                budget,
                heap,
                Value::Object(target),
                Properties::AllKeys,
            ))
            .await
            .map(Complete);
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
    let pending = match resume.0 {
        Saved::Keys(next) => Ok(jillclimb_proxy_keys::prepare(
            host, budget, heap, next, result,
        )),
        Saved::Guest(owner, phase) => Err((budget, heap, owner, phase)),
    };
    // Fresh descriptor keys and proxy forwarding run on the same bounded
    // native stack as the suspended module job. Poll each branch into one
    // result slot without keeping another continuation frame on that stack.
    async move {
        let mut output = Err(Fault::InvalidState);
        let (budget, heap, owner, phase) = match pending {
            Ok(keys) => {
                pin!(jillclimb_call::wrap(
                    pin!(keys.run()),
                    |next| Resume(Saved::Keys(next)),
                    &mut output
                ))
                .await;
                return output;
            }
            Err(owners) => owners,
        };
        owner.enter(heap)?;
        heap.check_payer(budget)?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        if let Err(stop) = budget.fuel(host, 1).await {
            return Err(stop.fault());
        }
        let value = match result {
            Ok(value) => value,
            Err(value) => return Ok(Complete(Throw(value))),
        };
        match phase {
            Phase::Apply | Phase::Return => return Ok(Complete(Return(value))),
            Phase::Setter => return Ok(boolean(true)),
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
                return pin!(apply(host, budget, heap, target, property, step)).await;
            }
            Phase::Proxy(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_proxy_method::resume(
                        host,
                        budget,
                        heap,
                        next,
                        Ok(value)
                    )),
                    |next| Resume(Saved::Guest(owner, Phase::Proxy(next))),
                    &mut output,
                ))
                .await;
            }
            Phase::Describe(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_proxy_descriptor::resume(
                        host,
                        budget,
                        heap,
                        next,
                        Ok(value)
                    )),
                    |next| Resume(Saved::Guest(owner, Phase::Describe(next))),
                    &mut output,
                ))
                .await;
            }
            Phase::Definition(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_property_definition::resume(
                        host,
                        budget,
                        heap,
                        next,
                        Ok(value)
                    )),
                    |next| Resume(Saved::Guest(owner, Phase::Definition(next))),
                    &mut output,
                ))
                .await;
            }
        }
        output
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
        return step.try_map_resume(|next| {
            Resume::guest(
                heap,
                Phase::Key {
                    target,
                    property,
                    next,
                },
            )
        });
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
            let owner = heap.suspend_getter(())?;
            let mut output = Err(Fault::InvalidState);
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_property_definition::define(
                    host, budget, heap, target, primitive, attributes
                )),
                |next| Resume(Saved::Guest(owner, Phase::Definition(next))),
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
            return Ok(boolean(own.is_none()));
        }
        let Some(desc) = own else {
            return Ok(Complete(Return(Value::Undefined)));
        };
        return pin!(jillclimb_descriptor_value::publish(
            host,
            budget,
            heap,
            desc.into()
        ))
        .await
        .map(|id| Complete(Return(Value::Object(id))));
    }
    let key = pin!(name.retain(host, budget, heap)).await?;
    match query {
        Own::Delete => {
            if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
                return pin!(intercept(host, budget, heap, slots, Request::Delete(key))).await;
            }
            heap.delete(host, budget, target, key).map(boolean)
        }
        Own::Describe => pin!(own_query(host, budget, heap, None, target, key)).await,
    }
}

/// An explicit trap still performs `ToPropertyDescriptor`. Only an absent
/// trap forwards the caller's demand to the next target.
pub async fn own_query<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    query: Option<OwnQuery>,
    target: ObjectId,
    key: PropertyKey,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    if let ObjectKind::Proxy { slots, .. } = heap.kind(target)? {
        let step = pin!(jillclimb_proxy_descriptor::begin(
            host,
            budget,
            heap,
            slots,
            key,
            jillclimb_proxy_descriptor::Action::Get(query),
        ))
        .await?;
        return step.try_map_resume(|next| Resume::guest(heap, Phase::Describe(next)));
    }
    pin!(jillclimb_descriptor_value::get_own(
        host, budget, heap, target, key
    ))
    .await
    .map(Complete)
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
    step.try_map_resume(|next| Resume::guest(heap, Phase::Proxy(next)))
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
            return Ok(boolean(false));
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
                return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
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
            let resume = Resume::guest(heap, Phase::Return)?;
            return chain.request(key).forward(heap, owner, resume);
        }
    };
    match chain {
        Chain::Has => Ok(boolean(own.is_some())),
        Chain::Get(receiver) => {
            let get = own.map_or(Get::Value(Value::Undefined), Get::from_descriptor);
            get.step(receiver, &())
                .try_map_resume(|()| Resume::guest(heap, Phase::Return))
        }
        Chain::Set { value, receiver } => {
            if let Some(set) = Set::inherited(own) {
                return Ok(if let Set::Setter(callee) = set {
                    CallStep::Call {
                        callee,
                        receiver,
                        args: Arguments::One(value),
                        resume: Resume::guest(heap, Phase::Setter)?,
                    }
                } else {
                    boolean(false)
                });
            }
            let Value::Object(object) = receiver else {
                return Ok(boolean(false));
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
        return step.try_map_resume(|next| Resume::guest(heap, Phase::Definition(next)));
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
            return Ok(boolean(success));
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
        return Ok(boolean(false));
    };
    let step = pin!(jillclimb_property_definition::partial(
        host, budget, heap, object, key, descriptor
    ))
    .await?;
    step.try_map_resume(|next| Resume::guest(heap, Phase::Definition(next)))
}

fn construct<H>(
    heap: &mut Heap<H>,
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
        resume: Resume::guest(heap, Phase::Return)?,
    })
}

const fn boolean(value: bool) -> CallStep<Resume> {
    Complete(Return(Value::Boolean(value)))
}
