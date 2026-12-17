//! Single-property Object methods, including legacy accessor methods.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_coerce::PropertyName;
use jillclimb_descriptor_value::{Exposure, requires_dispatch};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{ObjectMethod, ReflectMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{AttributeKind, Attributes, Change, Descriptor, Partial};
use jillclimb_proxy_trap::reflect;
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const UNDEFINED: CallStep<Resume> = Complete(Return(Value::Undefined));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Operation, jillclimb_text_primitive::Resume),
    Define(ObjectId, jillclimb_property_definition::Resume),
    Applied(Value),
    Describe,
    Attributes(Query, ObjectId, PropertyKey),
    Parent(Query, PropertyKey),
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Query(Value, Query),
    Define(ObjectId),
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
        call: Call<'_>,
        step: CallStep<jillclimb_text_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Complete(Return(primitive)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        let mut text = None;
        match self {
            Self::Query(receiver, query) => {
                let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
                pin!(query.begin(host, budget, heap, receiver, name)).await
            }
            Self::Define(id) => {
                let attributes = call.arg(2);
                if !matches!(attributes, Value::Object(_)) {
                    return Ok(TYPE_ERROR);
                }
                if requires_dispatch(heap.kind(id)?) {
                    let target = Value::Object(id);
                    // Conversion of this primitive has no further guest effects.
                    return reflect(
                        heap,
                        ReflectMethod::DefineProperty,
                        Arguments::Three([target, primitive, attributes]),
                        Resume(Phase::Applied(target)),
                    );
                }
                let step = pin!(jillclimb_property_definition::define(
                    host, budget, heap, id, primitive, attributes
                ))
                .await?;
                Ok(defined(id, step))
            }
            Self::Install {
                receiver,
                function,
                getter,
            } => {
                let name = PropertyName::new(host, budget, heap, primitive, &mut text)?;
                let change = if getter {
                    Change::Accessor {
                        get: Some(Some(function)),
                        set: None,
                    }
                } else {
                    Change::Accessor {
                        get: None,
                        set: Some(Some(function)),
                    }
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
    Lookup { getter: bool },
}

impl Query {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        receiver: Value,
        name: PropertyName<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let observation = if let Value::Object(id) = receiver {
            self.inspect(host, budget, heap, id, name)?
        } else if matches!(receiver, Value::Null | Value::Undefined) {
            return Ok(TYPE_ERROR);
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
                if matches!(self, Self::Describe) {
                    return reflect(
                        heap,
                        ReflectMethod::GetOwnPropertyDescriptor,
                        Arguments::Two([Value::Object(id), key.value()]),
                        Resume(Phase::Describe),
                    );
                }
                return jillclimb_proxy_trap::own_attributes(
                    heap,
                    id,
                    key,
                    Resume(Phase::Attributes(self, id, key)),
                );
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
                desc.into(),
                Exposure::Guest
            ))
            .await?;
            return Ok(Complete(Return(Value::Object(id))));
        }
        Ok(self.answer(descriptor.map(Descriptor::attributes)))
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
            if descriptor.is_some() || !matches!(self, Self::Lookup { .. }) {
                return Ok(Observation::Local(descriptor));
            }
            let Some(parent) = heap.prototype(object)? else {
                return Ok(Observation::Local(None));
            };
            object = parent;
        }
    }

    fn answer(self, attributes: Option<Attributes>) -> CallStep<Resume> {
        match self {
            Self::Describe => UNDEFINED,
            Self::Has { enumerable } => {
                let present = attributes.is_some_and(|own| !enumerable || own.enumerable);
                Complete(Return(Value::Boolean(present)))
            }
            Self::Lookup { getter } => {
                if let Some(own) = attributes
                    && let AttributeKind::Accessor { get, set } = own.kind
                {
                    let function = if getter { get } else { set };
                    Complete(Return(function.map_or(Value::Undefined, Value::Object)))
                } else {
                    UNDEFINED
                }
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
            return Ok(TYPE_ERROR);
        };
        (Operation::Define(id), call.arg(1))
    } else if matches!(
        method,
        ObjectMethod::GetOwnPropertyDescriptor | ObjectMethod::HasOwn
    ) {
        let target = call.arg(0);
        if matches!(target, Value::Null | Value::Undefined) {
            return Ok(TYPE_ERROR);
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
            return Ok(TYPE_ERROR);
        }
        heap.check_value(receiver)?;
        let op = if matches!(
            method,
            ObjectMethod::DefineGetter | ObjectMethod::DefineSetter
        ) {
            let Value::Object(function) = call.arg(1) else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(function)?.is_callable() {
                return Ok(TYPE_ERROR);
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
                Query::Lookup {
                    getter: method == ObjectMethod::LookupGetter,
                },
            )
        } else {
            return Err(Fault::InvalidState);
        };
        (op, call.arg(0))
    };
    let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, key)).await?;
    pin!(op.apply(host, budget, heap, call, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    match state.0 {
        Phase::Key(op, next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(op.apply(host, budget, heap, call, step)).await
        }
        Phase::Define(id, next) => {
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
        Phase::Applied(target) => {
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
        Phase::Describe => {
            jillclimb_proxy_trap::descriptor(host, budget, heap, value)?;
            Ok(Complete(Return(value)))
        }
        Phase::Attributes(query, id, key) => {
            let attributes = jillclimb_proxy_trap::attributes(host, budget, heap, value)?;
            if matches!(query, Query::Lookup { .. }) && attributes.is_none() {
                return reflect(
                    heap,
                    ReflectMethod::GetPrototypeOf,
                    Arguments::One(Value::Object(id)),
                    Resume(Phase::Parent(query, key)),
                );
            }
            Ok(query.answer(attributes))
        }
        Phase::Parent(query, key) => {
            if matches!(value, Value::Null) {
                Ok(UNDEFINED)
            } else if matches!(value, Value::Object(_)) {
                pin!(query.begin(host, budget, heap, value, PropertyName::Existing(key))).await
            } else {
                Err(Fault::InvalidState)
            }
        }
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
) -> Result<CallStep<Resume>, Fault<H::Error>>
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
        let mut batch = heap.batch();
        let id = to_object_in(host, budget, &mut batch, receiver)?.ok_or(Fault::InvalidState)?;
        let key = match name {
            PropertyName::Existing(key) => key,
            PropertyName::Unstored(units) => {
                PropertyKey::String(batch.intern(host, budget, units)?)
            }
        };
        let success = batch.define(host, budget, id, key, update)?;
        budget.check(host)?;
        return Ok(if success { UNDEFINED } else { TYPE_ERROR });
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
            Resume(Phase::Applied(Value::Undefined))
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
            return Ok(if success { UNDEFINED } else { TYPE_ERROR });
        }
    };
    let result = pin!(jillclimb_descriptor_value::apply(
        host, budget, heap, object, key, update
    ))
    .await?;
    Ok(Complete(result.required(Value::Undefined)))
}

fn defined(
    id: ObjectId,
    step: CallStep<jillclimb_property_definition::Resume>,
) -> CallStep<Resume> {
    if let Complete(Return(Value::Boolean(applied))) = step {
        if applied {
            Complete(Return(Value::Object(id)))
        } else {
            TYPE_ERROR
        }
    } else {
        step.map_resume(|next| Resume(Phase::Define(id, next)))
    }
}
