//! Single-property Object and Reflect operations on integer-indexed objects.
#![no_std]

use core::pin::pin;

use jillclimb_access::Set;
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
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

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Target, jillclimb_primitive::Resume),
    Object(jillclimb_object_property::Resume),
    Reflect(jillclimb_reflect_builtin::Resume),
    Descriptor(Target, Index, jillclimb_descriptor_read::Resume),
    Write(jillclimb_view_reference::Assignment),
    Receiver(jillclimb_property_definition::Resume),
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    object: ObjectId,
    method: Method,
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Object(O),
    Reflect(R),
}

impl Target {
    pub fn select<H>(
        heap: &Heap<H>,
        method: Builtin,
        call: Call<'_>,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let method = if let Builtin::Reflect(m) = method {
            Method::Reflect(m)
        } else if let Builtin::Object(m) = method {
            Method::Object(m)
        } else {
            return Ok(None);
        };
        let value = match method {
            Method::Reflect(
                R::OwnKeys
                | R::PreventExtensions
                | R::Has
                | R::Get
                | R::Set
                | R::DeleteProperty
                | R::GetOwnPropertyDescriptor
                | R::DefineProperty,
            )
            | Method::Object(
                O::PreventExtensions | O::HasOwn | O::GetOwnPropertyDescriptor | O::DefineProperty,
            ) => call.arg(0),
            Method::Object(O::HasOwnProperty | O::PropertyIsEnumerable) => call.receiver,
            Method::Reflect(_) | Method::Object(_) => return Ok(None),
        };
        if let Value::Object(object) = value
            && matches!(heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            return Ok(Some(Self { object, method }));
        }
        Ok(None)
    }

    const fn key_arg(self) -> usize {
        if matches!(
            self.method,
            Method::Object(O::HasOwnProperty | O::PropertyIsEnumerable)
        ) {
            0
        } else {
            1
        }
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge_fuel(views.host, 1).await?;
        if call.new_target.is_some() {
            return Ok(TYPE_ERROR);
        }
        if matches!(
            self.method,
            Method::Reflect(R::PreventExtensions) | Method::Object(O::PreventExtensions)
        ) {
            let shape = views.indexed(self.object)?.backing.shape;
            let success = views.heap.prevent_typed_extensions(
                views.host,
                views.budget,
                self.object,
                shape,
            )?;
            return Ok(self.mutation(success));
        }
        if matches!(self.method, Method::Reflect(R::OwnKeys)) {
            let keys = pin!(views.keys(self.object)).await?;
            return Ok(Complete(Return(Value::Object(keys))));
        }
        let key = call.arg(self.key_arg());
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            key,
            Hint::String
        ))
        .await?;
        pin!(self.key(views, call, step)).await
    }

    async fn key<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(key)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        let Some(index) = jillclimb_view_reference::index(views, key)? else {
            return pin!(self.ordinary(views, call, key)).await;
        };
        let value = match self.method {
            Method::Reflect(R::Has)
            | Method::Object(O::HasOwn | O::HasOwnProperty | O::PropertyIsEnumerable) => {
                Value::Boolean(views.has(self.object, index)?)
            }
            Method::Reflect(R::DeleteProperty) => Value::Boolean(!views.has(self.object, index)?),
            Method::Reflect(R::Get) => pin!(views.get(self.object, index))
                .await?
                .unwrap_or(Value::Undefined),
            Method::Reflect(R::Set) => return pin!(self.set(views, call, index)).await,
            Method::Reflect(R::GetOwnPropertyDescriptor)
            | Method::Object(O::GetOwnPropertyDescriptor) => {
                pin!(views.describe(self.object, index)).await?
            }
            Method::Reflect(R::DefineProperty) | Method::Object(O::DefineProperty) => {
                let Value::Object(attrs) = call.arg(2) else {
                    return Ok(TYPE_ERROR);
                };
                let read =
                    jillclimb_descriptor_read::read(views.host, views.budget, views.heap, attrs)?;
                return pin!(self.define(views, index, read)).await;
            }
            Method::Reflect(_) | Method::Object(_) => return Err(Fault::InvalidState),
        };
        Ok(Complete(Return(value)))
    }

    /// Preserve an omitted receiver and pass only a converted key to the
    /// ordinary path. An object key must observe conversion exactly once.
    async fn ordinary<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        key: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let mut args = [call.arg(0), call.arg(1), call.arg(2), call.arg(3)];
        *args.get_mut(self.key_arg()).ok_or(Fault::InvalidState)? = key;
        let args = args
            .get(..call.args.len().min(args.len()))
            .ok_or(Fault::InvalidState)?;
        let call = Call { args, ..call };
        match self.method {
            Method::Reflect(m) => {
                let step = pin!(jillclimb_reflect_builtin::call(
                    views.host,
                    views.budget,
                    views.heap,
                    m,
                    call
                ))
                .await?;
                Ok(step.map_resume(|next| Resume(Phase::Reflect(next))))
            }
            Method::Object(m) => {
                let step = pin!(jillclimb_object_property::begin(
                    views.host,
                    views.budget,
                    views.heap,
                    m,
                    call
                ))
                .await?;
                Ok(step.map_resume(|next| Resume(Phase::Object(next))))
            }
        }
    }

    async fn define<H>(
        self,
        views: &mut Views<'_, H>,
        index: Index,
        read: Read,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let desc = match read {
            Read::Invalid => return Ok(TYPE_ERROR),
            Read::Intercept(next) => {
                let step = pin!(next.intercept(views.host, views.budget, views.heap)).await?;
                return Ok(step.map_resume(|next| Resume(Phase::Descriptor(self, index, next))));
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
                    resume: Resume(Phase::Descriptor(self, index, resume)),
                });
            }
            Read::Complete(desc) => desc,
        };
        match views.prepare_define(self.object, index, desc)? {
            Definition::Reject => Ok(self.mutation(false)),
            Definition::Unchanged => Ok(self.mutation(true)),
            Definition::Write(value) => {
                let step = pin!(jillclimb_view_reference::assign(
                    views,
                    self.object,
                    index,
                    value,
                    self.success()
                ))
                .await?;
                Ok(step.map_resume(|next| Resume(Phase::Write(next))))
            }
        }
    }

    const fn success(self) -> Value {
        match self.method {
            Method::Object(_) => Value::Object(self.object),
            Method::Reflect(_) => Value::Boolean(true),
        }
    }

    const fn mutation(self, success: bool) -> CallStep<Resume> {
        if success {
            Complete(Return(self.success()))
        } else if matches!(self.method, Method::Object(_)) {
            TYPE_ERROR
        } else {
            Complete(Return(Value::Boolean(false)))
        }
    }

    async fn set<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        index: Index,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let value = call.arg(2);
        let source = Value::Object(self.object);
        let receiver = call.args.get(3).copied().unwrap_or(source);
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
            Value::Boolean(true)
        ))
        .await?;
        Ok(step.map_resume(|next| Resume(Phase::Write(next))))
    }
}

/// Use the receiver's own descriptor. A shadowing accessor rejects
/// the write without invoking its setter.
async fn set_data<H>(
    views: &mut Views<'_, H>,
    receiver: ObjectId,
    index: usize,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = views.host;
    let mut digits = [0; 20];
    let units = jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
    let exotic = jillclimb_descriptor_value::requires_dispatch(views.heap.kind(receiver)?);
    let slots = if exotic { 1 } else { 2 };
    pin!(views.heap.reserve(host, views.budget, slots, units.len())).await?;
    let mut batch = views.heap.batch();
    let key = PropertyKey::String(batch.intern(host, views.budget, units)?);
    if exotic {
        // The receiver observes [[GetOwnProperty]] then [[DefineOwnProperty]].
        // A proxy's set trap is irrelevant to this inherited write.
        let step = jillclimb_property_definition::assign(&batch, receiver, key, value)?;
        views.budget.check(host)?;
        batch.commit();
        return Ok(step.map_resume(|next| Resume(Phase::Receiver(next))));
    }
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
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge_fuel(views.host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(value) => return Ok(Complete(Throw(value))),
    };
    let mut output = Err(Fault::InvalidState);
    match next.0 {
        Phase::Key(target, next) => {
            let step = pin!(jillclimb_primitive::resume(
                views.host,
                views.budget,
                views.heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(target.key(views, call, step)).await;
        }
        Phase::Descriptor(target, index, next) => {
            let read = next.read(views.host, views.budget, views.heap, value)?;
            return pin!(target.define(views, index, read)).await;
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
                |next| Resume(Phase::Reflect(next)),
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
                    call,
                    Ok(value)
                )),
                |next| Resume(Phase::Object(next)),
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
                |next| Resume(Phase::Receiver(next)),
                &mut output
            ))
            .await
        }
        Phase::Write(next) => {
            pin!(jillclimb_call::wrap(
                pin!(next.resume(views, Ok(value))),
                |next| Resume(Phase::Write(next)),
                &mut output
            ))
            .await
        }
    }
    output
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
    Ok(step.map_resume(|next| Resume(Phase::Reflect(next))))
}
