//! Single-property Object methods, including legacy accessor methods.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_coerce::PropertyName;
use jillclimb_descriptor_value::requires_dispatch;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::ObjectMethod;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{AttributeKind, Attributes, Change, Descriptor, Partial};
use jillclimb_proxy_trap::{DefinitionKey, Reflect, reflect};
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const UNDEFINED: CallStep<Phase> = Complete(Return(Value::Undefined));

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

impl Resume {
    pub const fn owner(&self) -> PendingGetter<()> {
        self.0.owner()
    }

    fn suspend<H>(
        heap: &mut Heap<H>,
        step: CallStep<Phase>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let phase = match step {
            Complete(outcome) => return Ok(Complete(outcome)),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
        };
        let pending = heap.suspend_getter(phase)?;
        Ok(step.map_resume(|_| Self(pending)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Operation, jillclimb_text_primitive::Resume),
    Property(Response),
}

/// Finishing key coercion can trigger a fresh lookup. Keep the other
/// response handlers off that native poll stack.
#[derive(Clone, Copy, Debug)]
enum Response {
    Define(ObjectId, jillclimb_property_definition::Resume),
    Applied(Value),
    Describe,
    Attributes(Query, ObjectId, PropertyKey),
    Parent(Accessor, PropertyKey),
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Query(Value, Query),
    Define(ObjectId, Value),
    Install {
        receiver: Value,
        function: ObjectId,
        getter: bool,
    },
}

impl Operation {
    async fn apply<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<jillclimb_text_primitive::Resume>,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Complete(Return(primitive)) = step else {
            return Ok(step.map_resume(|next| Phase::Key(self, next)));
        };
        let mut text = None;
        match self {
            Self::Query(receiver, query) => {
                let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
                pin!(query.begin(host, budget, heap, receiver, name)).await
            }
            Self::Define(id, attributes) => {
                let Value::Object(descriptor) = attributes else {
                    return Ok(type_error());
                };
                if requires_dispatch(heap.kind(id)?) {
                    let target = Value::Object(id);
                    // Conversion of this primitive has no further guest effects.
                    return reflect(
                        heap,
                        id,
                        Reflect::DefineProperty {
                            key: DefinitionKey::from_primitive(primitive)
                                .ok_or(Fault::InvalidState)?,
                            attributes: descriptor,
                        },
                        Phase::Property(Response::Applied(target)),
                    );
                }
                pin!(jillclimb_property_definition::define(
                    host, budget, heap, id, primitive, attributes
                ))
                .await
                .map(|step| defined(id, step))
            }
            Self::Install {
                receiver,
                function,
                getter,
            } => {
                let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
                let change = if getter {
                    Change::Getter(Some(function))
                } else {
                    Change::Setter(Some(function))
                };
                let update = Partial {
                    change,
                    enumerable: Some(true),
                    configurable: Some(true),
                };
                pin!(install(host, budget, heap, receiver, name, update)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Query {
    Has { enumerable: bool },
    Describe,
    Lookup(Accessor),
}

impl Query {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: Value,
        name: PropertyName<'_>,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let observation = if let Value::Object(id) = receiver {
            self.inspect(host, budget, heap, id, name)?
        } else if matches!(receiver, Value::Null | Value::Undefined) {
            return Ok(type_error());
        } else {
            // A primitive wrapper cannot escape an own-descriptor query.
            // An inherited interception concerns the ancestor alone.
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let object =
                to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
            self.inspect(host, budget, &batch, object, name)?
        };
        let descriptor = match observation {
            Observation::Intercept(id) => {
                let key = pin!(name.retain(host, budget, heap)).await?;
                return self.intercept(heap, id, key);
            }
            Observation::Local(desc) => desc,
        };
        if let Self::Describe = self
            && let Some(desc) = descriptor
        {
            let id = pin!(jillclimb_descriptor_value::publish(
                host,
                budget,
                heap,
                desc.into()
            ))
            .await?;
            return Ok(Complete(Return(Value::Object(id))));
        }
        Ok(self.answer(descriptor.map(Descriptor::attributes)))
    }

    fn intercept<H>(
        self,
        heap: &Heap<H>,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Self::Describe = self {
            return reflect(
                heap,
                id,
                Reflect::GetOwnPropertyDescriptor(key),
                Phase::Property(Response::Describe),
            );
        }
        jillclimb_proxy_trap::own_attributes(
            heap,
            id,
            key,
            Phase::Property(Response::Attributes(self, id, key)),
        )
    }

    fn inspect<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut object: ObjectId,
        name: PropertyName<'_>,
    ) -> Result<Observation, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut remaining = heap.slot_count()?;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            if requires_dispatch(heap.kind(object)?) {
                return Ok(Observation::Intercept(object));
            }
            let descriptor = match name {
                PropertyName::Existing(key) => heap.own(host, budget, object, key)?,
                PropertyName::Unstored(units) => heap.own_units(host, budget, object, units)?,
            };
            if descriptor.is_some() || !matches!(self, Self::Lookup(_)) {
                return Ok(Observation::Local(descriptor));
            }
            let Some(parent) = heap.prototype(object)? else {
                return Ok(Observation::Local(None));
            };
            object = parent;
        }
    }

    fn answer(self, attributes: Option<Attributes>) -> CallStep<Phase> {
        match self {
            Self::Describe => UNDEFINED,
            Self::Has { enumerable } => {
                let present = attributes.is_some_and(|own| !enumerable || own.enumerable);
                Complete(Return(Value::Boolean(present)))
            }
            Self::Lookup(accessor) => {
                if let Some(own) = attributes
                    && let AttributeKind::Accessor { get, set } = own.kind
                {
                    let function = match accessor {
                        Accessor::Getter => get,
                        Accessor::Setter => set,
                    };
                    Complete(Return(function.map_or(Value::Undefined, Value::Object)))
                } else {
                    UNDEFINED
                }
            }
        }
    }
}

/// Only a legacy accessor lookup follows a missing descriptor to a
/// parent. Its key is already retained, and no primitive wrapper can
/// be needed here. Keep that separate from starting a fresh query.
#[derive(Clone, Copy, Debug)]
enum Accessor {
    Getter,
    Setter,
}

impl Accessor {
    fn resume_parent<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        parent: Value,
        key: PropertyKey,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let id = match parent {
            Value::Null => return Ok(UNDEFINED),
            Value::Object(id) => id,
            Value::Undefined
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => return Err(Fault::InvalidState),
        };
        let query = Query::Lookup(self);
        match query.inspect(host, budget, heap, id, PropertyName::Existing(key))? {
            Observation::Intercept(target) => query.intercept(heap, target, key),
            Observation::Local(descriptor) => {
                Ok(query.answer(descriptor.map(Descriptor::attributes)))
            }
        }
    }
}

enum Observation {
    Local(Option<Descriptor>),
    Intercept(ObjectId),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let (op, key) = if matches!(
        method,
        ObjectMethod::HasOwnProperty | ObjectMethod::PropertyIsEnumerable
    ) {
        // These prototype methods coerce the key before rejecting nullish receivers.
        let enumerable = method == ObjectMethod::PropertyIsEnumerable;
        (
            Operation::Query(call.receiver, Query::Has { enumerable }),
            call.arg(0),
        )
    } else if method == ObjectMethod::DefineProperty {
        let Value::Object(id) = call.arg(0) else {
            return Ok(type_error());
        };
        (Operation::Define(id, call.arg(2)), call.arg(1))
    } else if matches!(
        method,
        ObjectMethod::GetOwnPropertyDescriptor | ObjectMethod::HasOwn
    ) {
        let target = call.arg(0);
        if matches!(target, Value::Null | Value::Undefined) {
            return Ok(type_error());
        }
        heap.check_value(target)?;
        let query = if method == ObjectMethod::HasOwn {
            Query::Has { enumerable: false }
        } else {
            Query::Describe
        };
        (Operation::Query(target, query), call.arg(1))
    } else {
        let receiver = call.receiver;
        if matches!(receiver, Value::Null | Value::Undefined) {
            return Ok(type_error());
        }
        heap.check_value(receiver)?;
        let op = if matches!(
            method,
            ObjectMethod::DefineGetter | ObjectMethod::DefineSetter
        ) {
            let Value::Object(function) = call.arg(1) else {
                return Ok(type_error());
            };
            if !heap.kind(function)?.is_callable() {
                return Ok(type_error());
            }
            Operation::Install {
                receiver,
                function,
                getter: method == ObjectMethod::DefineGetter,
            }
        } else if matches!(
            method,
            ObjectMethod::LookupGetter | ObjectMethod::LookupSetter
        ) {
            Operation::Query(
                receiver,
                Query::Lookup(if method == ObjectMethod::LookupGetter {
                    Accessor::Getter
                } else {
                    Accessor::Setter
                }),
            )
        } else {
            return Err(Fault::InvalidState);
        };
        (op, call.arg(0))
    };
    let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, key)).await?;
    let step = pin!(op.apply(host, budget, heap, step)).await?;
    Resume::suspend(heap, step)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let phase = state.0.enter(heap)?;
    pin!(budget.charge_fuel(host, 1)).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    let step = match phase {
        Phase::Key(op, next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(op.apply(host, budget, heap, step)).await
        }
        Phase::Property(response) => pin!(respond(host, budget, heap, response, value)).await,
    }?;
    Resume::suspend(heap, step)
}

async fn respond<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    response: Response,
    value: Value,
) -> Result<CallStep<Phase>, Fault<H::Error>>
where
    H: HeapHost,
{
    match response {
        Response::Define(id, next) => {
            let step = pin!(jillclimb_property_definition::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(defined(id, step))
        }
        Response::Applied(target) => {
            let Value::Boolean(success) = value else {
                return Err(Fault::InvalidState);
            };
            Ok(if success {
                Complete(Return(target))
            } else {
                let message = jillclimb_error_object::Diagnostic::Type(
                    "object rejected the property definition",
                );
                let error = pin!(message.create(host, budget, heap)).await?;
                Complete(Throw(Value::Object(error)))
            })
        }
        Response::Describe => {
            jillclimb_proxy_trap::descriptor(host, budget, heap, value)?;
            Ok(Complete(Return(value)))
        }
        Response::Attributes(query, id, key) => {
            let attributes = jillclimb_proxy_trap::attributes(host, budget, heap, value)?;
            if let Query::Lookup(accessor) = query
                && attributes.is_none()
            {
                return reflect(
                    heap,
                    id,
                    Reflect::GetPrototypeOf,
                    Phase::Property(Response::Parent(accessor, key)),
                );
            }
            Ok(query.answer(attributes))
        }
        Response::Parent(accessor, key) => accessor.resume_parent(host, budget, heap, value, key),
    }
}

/// Both accessor installation methods return undefined on success.
async fn install<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    name: PropertyName<'_>,
    update: Partial,
) -> Result<CallStep<Phase>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(object) = receiver else {
        // Discard the accessor and any new name with the temporary wrapper.
        let (slots, units) = match name {
            PropertyName::Existing(_) => (2, 0),
            PropertyName::Unstored(units) => (3, units.len()),
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        return install_wrapper(host, budget, heap, receiver, name, update);
    };
    if requires_dispatch(heap.kind(object)?) {
        let key = pin!(name.retain(host, budget, heap)).await?;
        return pin!(jillclimb_descriptor_value::request(
            host,
            budget,
            heap,
            object,
            key,
            update,
            Phase::Property(Response::Applied(Value::Undefined))
        ))
        .await;
    }
    let key = match name {
        PropertyName::Existing(key) => key,
        PropertyName::Unstored(units) => {
            let success = pin!(jillclimb_property_definition::install_new(
                host, budget, heap, object, units, update
            ))
            .await?;
            return Ok(if success { UNDEFINED } else { type_error() });
        }
    };
    let result = pin!(jillclimb_descriptor_value::apply(
        host, budget, heap, object, key, update
    ))
    .await?;
    Ok(Complete(result.required(Value::Undefined)))
}

fn install_wrapper<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    name: PropertyName<'_>,
    update: Partial,
) -> Result<CallStep<Phase>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut batch = heap.batch();
    let id = to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
    let key = match name {
        PropertyName::Existing(key) => key,
        PropertyName::Unstored(units) => PropertyKey::String(batch.intern(host, budget, units)?),
    };
    let success = batch.define(host, budget, id, key, update)?;
    budget.check(host)?;
    Ok(if success { UNDEFINED } else { type_error() })
}

fn defined(id: ObjectId, step: CallStep<jillclimb_property_definition::Resume>) -> CallStep<Phase> {
    if let Complete(Return(Value::Boolean(applied))) = step {
        if applied {
            Complete(Return(Value::Object(id)))
        } else {
            type_error()
        }
    } else {
        step.map_resume(|next| Phase::Property(Response::Define(id, next)))
    }
}

const fn type_error<R>() -> CallStep<R>
where
    R: Copy,
{
    Complete(Error(ErrorKind::Type))
}
