//! Single-property Object and Reflect operations on integer-indexed objects.
#![no_std]

use core::pin::pin;

use jillclimb_access::Set;
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{self, Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind, OwnQuery};
use jillclimb_descriptor_read::Read;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, ObjectMethod as O, ReflectMethod as R};
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_property::Element;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::{Definition, Views};

const TYPE_ERROR: CallStep<Phase> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_view_reference::Pending<Phase>);

impl Resume {
    fn capture<H>(
        views: &mut Views<'_, H>,
        step: CallStep<Phase>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let phase = match step {
            Complete(result) => return Ok(Complete(result)),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
        };
        let saved = Self(jillclimb_view_reference::Pending::new(views, phase)?);
        Ok(step.map_resume(|_| saved))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Property, jillclimb_primitive::Resume),
    Object(jillclimb_object_property::Resume),
    Reflect(jillclimb_reflect_builtin::Resume),
    Descriptor(Mutation, Index, jillclimb_descriptor_read::Resume),
    Write(jillclimb_view_reference::Assignment),
    Receiver(jillclimb_property_definition::Resume),
}

/// Retain the selecting heap and its stores until the first guest call.
/// Only an omitted receiver defaults to the target.
pub struct Target<'v, 'a, H: HeapHost + BufferHost + BigIntHost> {
    views: &'v mut Views<'a, H>,
    selection: Selection,
}

impl<'v, 'a, H: HeapHost + BufferHost + BigIntHost> Target<'v, 'a, H> {
    pub fn select(
        views: &'v mut Views<'a, H>,
        method: Builtin,
        call: Call<'_>,
    ) -> Result<Option<Self>, Fault<H::Error>> {
        Ok(Selection::select(views.heap, method, call)?.map(|selection| Self { views, selection }))
    }

    pub async fn begin(self) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let Self { views, selection } = self;
        views.budget.charge_fuel(views.host, 1).await?;
        if selection.constructing {
            return Ok(Complete(Error(ErrorKind::Type)));
        }
        let object = selection.object;
        let (method, key) = match selection.operation {
            Operation::PreventExtensions(origin) => {
                let success = views.heap.prevent_typed_extensions(
                    views.host,
                    views.budget,
                    object,
                    views.buffers,
                )?;
                return Ok(Complete(Mutation { object, origin }.mutation(success)));
            }
            Operation::OwnKeys => {
                let keys = pin!(views.keys(object)).await?;
                return Ok(Complete(Return(Value::Object(keys))));
            }
            Operation::Property(method, key) => (method, key),
        };
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            key,
            Hint::String
        ))
        .await?;
        let step = pin!(Property { object, method }.key(views, step)).await?;
        Resume::capture(views, step)
    }
}

struct Selection {
    object: ObjectId,
    operation: Operation,
    constructing: bool,
}

enum Operation {
    OwnKeys,
    PreventExtensions(Origin),
    Property(Method, Value),
}

#[derive(Clone, Copy, Debug)]
enum Origin {
    Object,
    Reflect,
}

#[derive(Clone, Copy, Debug)]
struct Property {
    object: ObjectId,
    method: Method,
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Has,
    HasOwn,
    HasOwnProperty,
    PropertyIsEnumerable,
    Delete,
    Get(Value),
    Set(Write),
    Describe(Origin),
    Define(Origin, Value),
}

#[derive(Clone, Copy, Debug)]
struct Write {
    value: Value,
    receiver: Value,
}

impl Selection {
    fn select<H>(
        heap: &Heap<H>,
        method: Builtin,
        call: Call<'_>,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prototype = matches!(
            method,
            Builtin::Object(O::HasOwnProperty | O::PropertyIsEnumerable)
        );
        let (object, key) = if prototype {
            (call.receiver, call.arg(0))
        } else {
            (call.arg(0), call.arg(1))
        };
        let method = if let Builtin::Reflect(m) = method {
            Ordinary::Reflect(m)
        } else if let Builtin::Object(m) = method {
            Ordinary::Object(m)
        } else {
            return Ok(None);
        };
        let operation = match method {
            Ordinary::Reflect(R::OwnKeys) => Operation::OwnKeys,
            Ordinary::Reflect(R::PreventExtensions) => {
                Operation::PreventExtensions(Origin::Reflect)
            }
            Ordinary::Reflect(R::Has) => Operation::Property(Method::Has, key),
            Ordinary::Reflect(R::Get) => Operation::Property(
                Method::Get(call.args.get(2).copied().unwrap_or(object)),
                key,
            ),
            Ordinary::Reflect(R::Set) => Operation::Property(
                Method::Set(Write {
                    value: call.arg(2),
                    receiver: call.args.get(3).copied().unwrap_or(object),
                }),
                key,
            ),
            Ordinary::Reflect(R::DeleteProperty) => Operation::Property(Method::Delete, key),
            Ordinary::Reflect(R::GetOwnPropertyDescriptor) => {
                Operation::Property(Method::Describe(Origin::Reflect), key)
            }
            Ordinary::Reflect(R::DefineProperty) => {
                Operation::Property(Method::Define(Origin::Reflect, call.arg(2)), key)
            }

            Ordinary::Object(O::PreventExtensions) => Operation::PreventExtensions(Origin::Object),
            Ordinary::Object(O::HasOwn) => Operation::Property(Method::HasOwn, key),
            Ordinary::Object(O::HasOwnProperty) => Operation::Property(Method::HasOwnProperty, key),
            Ordinary::Object(O::PropertyIsEnumerable) => {
                Operation::Property(Method::PropertyIsEnumerable, key)
            }
            Ordinary::Object(O::GetOwnPropertyDescriptor) => {
                Operation::Property(Method::Describe(Origin::Object), key)
            }
            Ordinary::Object(O::DefineProperty) => {
                Operation::Property(Method::Define(Origin::Object, call.arg(2)), key)
            }
            Ordinary::Reflect(_) | Ordinary::Object(_) => return Ok(None),
        };
        if let Value::Object(object) = object
            && matches!(heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            return Ok(Some(Self {
                object,
                operation,
                constructing: call.new_target.is_some(),
            }));
        }
        Ok(None)
    }
}

impl Property {
    async fn key<H>(
        self,
        views: &mut Views<'_, H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(key)) = step else {
            return Ok(step.map_resume(|next| Phase::Key(self, next)));
        };
        let Some(index) = jillclimb_view_reference::index(views, key)? else {
            return pin!(self.ordinary(views, key)).await;
        };
        let value = match self.method {
            Method::Has
            | Method::HasOwn
            | Method::HasOwnProperty
            | Method::PropertyIsEnumerable => Value::Boolean(views.has(self.object, index)?),
            Method::Delete => Value::Boolean(!views.has(self.object, index)?),
            Method::Get(_) => pin!(views.get(self.object, index))
                .await?
                .unwrap_or(Value::Undefined),
            Method::Set(write) => {
                return pin!(self.set(views, write, index)).await;
            }
            Method::Describe(_) => pin!(views.describe(self.object, index)).await?,
            Method::Define(origin, attributes) => {
                let Value::Object(attrs) = attributes else {
                    return Ok(TYPE_ERROR);
                };
                let read =
                    jillclimb_descriptor_read::read(views.host, views.budget, views.heap, attrs)?;
                return pin!(
                    Mutation {
                        object: self.object,
                        origin
                    }
                    .define(views, index, read)
                )
                .await;
            }
        };
        Ok(Complete(Return(value)))
    }

    /// Reconstruct a call from the captured operands and the converted key.
    /// An object key must observe conversion exactly once.
    async fn ordinary<H>(
        self,
        views: &mut Views<'_, H>,
        key: Value,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = Value::Object(self.object);
        let pair = Arguments::Two([object, key]);
        let (method, args) = match self.method {
            Method::Has => (Ordinary::Reflect(R::Has), pair),
            Method::HasOwn => (Ordinary::Object(O::HasOwn), pair),
            Method::HasOwnProperty => (Ordinary::Object(O::HasOwnProperty), Arguments::One(key)),
            Method::PropertyIsEnumerable => (
                Ordinary::Object(O::PropertyIsEnumerable),
                Arguments::One(key),
            ),
            Method::Delete => (Ordinary::Reflect(R::DeleteProperty), pair),
            Method::Get(receiver) => (
                Ordinary::Reflect(R::Get),
                Arguments::Three([object, key, receiver]),
            ),
            Method::Set(Write { value, receiver }) => (
                Ordinary::Reflect(R::Set),
                Arguments::Four([object, key, value, receiver]),
            ),
            Method::Describe(Origin::Object) => {
                (Ordinary::Object(O::GetOwnPropertyDescriptor), pair)
            }
            Method::Describe(Origin::Reflect) => {
                (Ordinary::Reflect(R::GetOwnPropertyDescriptor), pair)
            }
            Method::Define(Origin::Object, attrs) => (
                Ordinary::Object(O::DefineProperty),
                Arguments::Three([object, key, attrs]),
            ),
            Method::Define(Origin::Reflect, attrs) => (
                Ordinary::Reflect(R::DefineProperty),
                Arguments::Three([object, key, attrs]),
            ),
        };
        let call = Call {
            receiver: object,
            args: args.as_ref(),
            new_target: None,
        };
        match method {
            Ordinary::Reflect(m) => {
                let step = pin!(jillclimb_reflect_builtin::call(
                    views.host,
                    views.budget,
                    views.heap,
                    m,
                    call
                ))
                .await?;
                Ok(step.map_resume(Phase::Reflect))
            }
            Ordinary::Object(m) => {
                let step = pin!(jillclimb_object_property::begin(
                    views.host,
                    views.budget,
                    views.heap,
                    m,
                    call
                ))
                .await?;
                Ok(step.map_resume(Phase::Object))
            }
        }
    }

    async fn set<H>(
        self,
        views: &mut Views<'_, H>,
        write: Write,
        index: Index,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Write { value, receiver } = write;
        let source = Value::Object(self.object);
        let mut target = self.object;
        if views.is_immutable(target)? {
            return Ok(Complete(Return(Value::Boolean(false))));
        }
        if !receiver.same_value(source) {
            // Only a write to the same object converts a missing element.
            if !views.has(target, index)? {
                return Ok(Complete(Return(Value::Boolean(true))));
            }
            let Value::Object(other) = receiver else {
                return Ok(Complete(Return(Value::Boolean(false))));
            };
            if !matches!(views.heap.kind(other)?, ObjectKind::TypedArray { .. }) {
                let Index::At(i) = index else {
                    return Err(Fault::InvalidState);
                };
                return pin!(set_data(views, other, i, value)).await;
            }
            if views.is_immutable(other)? || !views.has(other, index)? {
                return Ok(Complete(Return(Value::Boolean(false))));
            }
            target = other;
        }
        let step = pin!(jillclimb_view_reference::assign(
            views,
            target,
            index,
            value,
            jillclimb_view_reference::Success::True
        ))
        .await?;
        Ok(step.map_resume(Phase::Write))
    }
}

enum Ordinary {
    Object(O),
    Reflect(R),
}

#[derive(Clone, Copy, Debug)]
struct Mutation {
    object: ObjectId,
    origin: Origin,
}

impl Mutation {
    async fn define<H>(
        self,
        views: &mut Views<'_, H>,
        index: Index,
        read: Read,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let desc = match read {
            Read::Invalid => return Ok(TYPE_ERROR),
            Read::Intercept(next) => {
                let step = pin!(next.intercept(views.host, views.budget, views.heap)).await?;
                return Ok(step.map_resume(|next| Phase::Descriptor(self, index, next)));
            }
            Read::Getter {
                callee,
                receiver,
                resume,
            } => {
                return Ok(CallStep::Call {
                    callee,
                    receiver: Value::Object(receiver),
                    args: Arguments::None,
                    resume: Phase::Descriptor(self, index, resume),
                });
            }
            Read::Complete(desc) => desc,
        };
        match views.prepare_define(self.object, index, desc)? {
            Definition::Reject => Ok(Complete(self.mutation(false))),
            Definition::Unchanged => Ok(Complete(self.mutation(true))),
            Definition::Write(value) => {
                let step = pin!(jillclimb_view_reference::assign(
                    views,
                    self.object,
                    index,
                    value,
                    match self.origin {
                        Origin::Object => jillclimb_view_reference::Success::Receiver,
                        Origin::Reflect => jillclimb_view_reference::Success::True,
                    }
                ))
                .await?;
                Ok(step.map_resume(Phase::Write))
            }
        }
    }

    const fn success(self) -> Value {
        match self.origin {
            Origin::Object => Value::Object(self.object),
            Origin::Reflect => Value::Boolean(true),
        }
    }

    const fn mutation(self, success: bool) -> BuiltinStep {
        if success {
            Return(self.success())
        } else if matches!(self.origin, Origin::Object) {
            Error(ErrorKind::Type)
        } else {
            Return(Value::Boolean(false))
        }
    }
}

pub fn handles<H>(heap: &Heap<H>, method: Builtin, call: Call<'_>) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(Selection::select(heap, method, call)?.is_some())
}

/// Use the receiver's own descriptor. A shadowing accessor rejects
/// the write without invoking its setter.
async fn set_data<H>(
    views: &mut Views<'_, H>,
    receiver: ObjectId,
    index: usize,
    value: Value,
) -> Result<CallStep<Phase>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = views.host;
    let mut digits = [0; 20];
    let units = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    let exotic = jillclimb_descriptor_value::requires_dispatch(views.heap.kind(receiver)?);
    let slots = if exotic { 1 } else { 2 };
    pin!(views.heap.reserve(host, views.budget, slots, units.len())).await?;
    if exotic {
        // The receiver observes [[GetOwnProperty]] then [[DefineOwnProperty]].
        // A proxy's set trap is irrelevant to this inherited write.
        let step = jillclimb_property_definition::assign_units(
            host,
            views.budget,
            views.heap,
            receiver,
            units,
            value,
        )?;
        return Ok(step.map_resume(Phase::Receiver));
    }
    let mut batch = views.heap.batch();
    let key = PropertyKey::String(batch.intern(host, views.budget, units)?);
    let success = match jillclimb_access::prepare_descriptor(
        host,
        views.budget,
        &batch,
        None,
        key,
        value,
        Value::Object(receiver),
    )? {
        Set::Reject => false,
        Set::Define {
            object, descriptor, ..
        } => batch.commit_define(host, views.budget, object, key, descriptor)?,
        Set::Setter(_) => return Err(Fault::InvalidState),
    };
    Ok(Complete(Return(Value::Boolean(success))))
}

pub async fn resume<H>(
    views: &mut Views<'_, H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let phase = next.0.enter(views)?;
    views.budget.charge_fuel(views.host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(value) => return Ok(Complete(Throw(value))),
    };
    let mut output = Err(Fault::InvalidState);
    match phase {
        Phase::Key(target, next) => {
            let step = pin!(jillclimb_primitive::resume(
                views.host,
                views.budget,
                views.heap,
                next,
                Ok(value)
            ))
            .await?;
            output = pin!(target.key(views, step)).await;
        }
        Phase::Descriptor(target, index, next) => {
            let read = next.read(views.host, views.budget, views.heap, value)?;
            output = pin!(target.define(views, index, read)).await;
        }
        Phase::Reflect(next) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_reflect_builtin::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    Ok(value)
                )),
                Phase::Reflect,
                &mut output
            ))
            .await
        }
        Phase::Object(next) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_object_property::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    Ok(value)
                )),
                Phase::Object,
                &mut output
            ))
            .await
        }
        Phase::Receiver(next) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_property_definition::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    Ok(value)
                )),
                Phase::Receiver,
                &mut output
            ))
            .await
        }
        Phase::Write(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(views, Ok(value))),
                Phase::Write,
                &mut output
            ))
            .await
        }
    }
    Resume::capture(views, output?)
}

/// Private query with a converted key. Do not manufacture a guest
/// descriptor when the index can be answered from bounds alone.
pub async fn own_query<H>(
    views: &mut Views<'_, H>,
    query: OwnQuery,
    object: ObjectId,
    key: PropertyKey,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge_fuel(views.host, 1).await?;
    if matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
        && let Some(index) = jillclimb_view_reference::index(views, key.value())?
    {
        let value = match (query, views.indexed(object)?.attributes(index)) {
            (_, None) => Value::Undefined,
            (OwnQuery::FixedValue, Some(Element::Immutable)) => {
                pin!(views.describe(object, index)).await?
            }
            (_, Some(element)) => element.reply(),
        };
        return Ok(Complete(Return(value)));
    }
    let step = pin!(jillclimb_reflect_builtin::own_query(
        views.host,
        views.budget,
        views.heap,
        Some(query),
        object,
        key,
    ))
    .await?;
    Resume::capture(views, step.map_resume(Phase::Reflect))
}
