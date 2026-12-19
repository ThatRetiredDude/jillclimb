//! Proxy handler lookup and internal calls on the guest frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PropertyRead, ProxySlots};
use jillclimb_intrinsic::{Builtin, ReflectMethod, RetainedReflect};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Cancellation, Fault};
use jillclimb_property::{Attributes, Descriptor, Element, Kind};
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: CallStep<()> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// The three outcomes of `GetMethod` after reading the handler property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Absent,
    Trap(ObjectId),
    Invalid,
}

/// An already converted key or an exact numeric index. Forwarding either
/// spelling cannot invoke guest conversion hooks.
#[derive(Clone, Copy)]
pub enum ReflectKey {
    Property(PropertyKey),
    Index(Length),
}

impl ReflectKey {
    fn value(self) -> Value {
        match self {
            Self::Property(key) => key.value(),
            Self::Index(index) => Value::Number(index.number()),
        }
    }
}

impl From<PropertyKey> for ReflectKey {
    fn from(key: PropertyKey) -> Self {
        Self::Property(key)
    }
}

/// Object.defineProperty may still owe `ToPropertyKey`, but must never
/// repeat an observable `ToPrimitive` when forwarding to Reflect.
#[derive(Clone, Copy)]
pub struct DefinitionKey(Value);

impl DefinitionKey {
    pub const fn from_primitive(value: Value) -> Option<Self> {
        match value {
            Value::Object(_) => None,
            Value::Undefined
            | Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => Some(Self(value)),
        }
    }
}

impl From<PropertyKey> for DefinitionKey {
    fn from(key: PropertyKey) -> Self {
        Self(key.value())
    }
}

/// Internal requests to the original Reflect methods. An omitted receiver
/// defaults to the target and differs from an explicit undefined receiver.
#[derive(Clone, Copy)]
pub enum Reflect {
    GetPrototypeOf,
    SetPrototypeOf(Option<ObjectId>),
    IsExtensible,
    PreventExtensions,
    OwnKeys,
    GetOwnPropertyDescriptor(PropertyKey),
    DefineProperty {
        key: DefinitionKey,
        attributes: ObjectId,
    },
    Has(ReflectKey),
    DeleteProperty(ReflectKey),
    Get {
        key: ReflectKey,
        receiver: Option<Value>,
    },
    Set {
        key: ReflectKey,
        value: Value,
        receiver: Option<Value>,
    },
}

impl Reflect {
    /// Proxy trap lookup and forwarding use the same method and operands.
    pub fn parts(self, target: ObjectId) -> (RetainedReflect, Arguments) {
        let target = Value::Object(target);
        match self {
            Self::GetPrototypeOf => (RetainedReflect::GetPrototypeOf, Arguments::One(target)),
            Self::SetPrototypeOf(proto) => (
                RetainedReflect::SetPrototypeOf,
                Arguments::Two([target, proto.map_or(Value::Null, Value::Object)]),
            ),
            Self::IsExtensible => (RetainedReflect::IsExtensible, Arguments::One(target)),
            Self::PreventExtensions => (RetainedReflect::PreventExtensions, Arguments::One(target)),
            Self::OwnKeys => (RetainedReflect::OwnKeys, Arguments::One(target)),
            Self::GetOwnPropertyDescriptor(key) => (
                RetainedReflect::GetOwnPropertyDescriptor,
                Arguments::Two([target, key.value()]),
            ),
            Self::DefineProperty { key, attributes } => (
                RetainedReflect::DefineProperty,
                Arguments::Three([target, key.0, Value::Object(attributes)]),
            ),
            Self::Has(key) => (RetainedReflect::Has, Arguments::Two([target, key.value()])),
            Self::DeleteProperty(key) => (
                RetainedReflect::DeleteProperty,
                Arguments::Two([target, key.value()]),
            ),
            Self::Get { key, receiver } => (
                RetainedReflect::Get,
                match receiver {
                    None => Arguments::Two([target, key.value()]),
                    Some(receiver) => Arguments::Three([target, key.value(), receiver]),
                },
            ),
            Self::Set {
                key,
                value,
                receiver,
            } => (
                RetainedReflect::Set,
                match receiver {
                    None => Arguments::Three([target, key.value(), value]),
                    Some(receiver) => Arguments::Four([target, key.value(), value, receiver]),
                },
            ),
        }
    }
}

/// A configurable target imposes no value constraint. Other targets may
/// require `SameValue` or checks on the presence of individual accessors.
#[derive(Clone, Copy, Debug)]
pub enum Current {
    Element(Element),
    Descriptor(Descriptor),
}

impl Current {
    pub const fn attributes(self) -> Attributes {
        match self {
            Self::Element(element) => element.attributes(),
            Self::Descriptor(desc) => desc.attributes(),
        }
    }
}

enum Read {
    Ordinary(CallStep<()>),
    Proxy(Operation),
    Indexed(Operation, usize),
}

impl Read {
    const fn selected(selection: Selection, receiver: Value) -> Self {
        let get = match selection {
            Selection::Absent
            | Selection::Namespace(PropertyRead::Absent)
            | Selection::Indexed(_, Index::Invalid) => Get::Value(Value::Undefined),
            Selection::Namespace(PropertyRead::Uninitialized) => {
                return Self::Ordinary(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Reference,
                )));
            }
            Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => {
                Get::from_descriptor(desc)
            }
            Selection::Proxy(owner) => return Self::Proxy(Operation::Get(owner, receiver)),
            Selection::Indexed(owner, Index::At(index)) => {
                return Self::Indexed(Operation::Get(owner, receiver), index);
            }
        };
        Self::Ordinary(get.step(receiver, &()))
    }

    const fn presence(selection: Selection) -> Self {
        let found = match selection {
            Selection::Absent | Selection::Indexed(_, Index::Invalid) => false,
            Selection::Own(_) => true,
            Selection::Namespace(property) => property.is_present(),
            Selection::Proxy(owner) => return Self::Proxy(Operation::Has(owner)),
            Selection::Indexed(owner, Index::At(index)) => {
                return Self::Indexed(Operation::Has(owner), index);
            }
        };
        Self::Ordinary(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
            found,
        ))))
    }

    fn key<H>(self, heap: &Heap<H>, key: PropertyKey) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Ordinary(step) => Ok(step),
            Self::Indexed(operation, index) => operation.indexed(heap, index),
            Self::Proxy(operation) => operation.request(heap, key.into()),
        }
    }

    fn by_name<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        units: &[u16],
    ) -> Result<Named, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = match self {
            Self::Ordinary(step) => step,
            Self::Indexed(operation, index) => operation.indexed(heap, index)?,
            Self::Proxy(operation) => {
                let Some(id) = heap.find(host, budget, units)? else {
                    return Ok(Named::Unstored(operation));
                };
                operation.request(heap, PropertyKey::String(id).into())?
            }
        };
        Ok(Named::Ready(step))
    }

    async fn named<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        units: &[u16],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let operation = match self.by_name(host, budget, heap, units) {
            Ok(Named::Ready(step)) => return Ok(step),
            Ok(Named::Unstored(operation)) => operation,
            Err(error) => return Err(error),
        };
        let reserved = pin!(heap.reserve(host, budget, 1, units.len())).await;
        let mut batch = match reserved {
            Ok(()) => heap.batch(),
            Err(error) => return Err(error),
        };
        match batch.intern(host, budget, units) {
            Ok(id) => Self::Proxy(operation).staged(host, budget, batch, id),
            Err(error) => Err(error),
        }
    }

    /// Only a proxy request exposes the staged string. An integer-indexed
    /// request already carries its index, so its spelling can be released.
    fn staged<H>(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        batch: Batch<'_, H>,
        name: StringId,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let retain = matches!(self, Self::Proxy(_));
        let step = self.key(&batch, PropertyKey::String(name))?;
        if let Err(stop) = budget.poll(cancel) {
            return Err(stop.fault());
        }
        if retain {
            batch.commit();
        }
        Ok(step)
    }
}

enum Named {
    Ready(CallStep<()>),
    Unstored(Operation),
}

enum Operation {
    Get(ObjectId, Value),
    Has(ObjectId),
}

impl Operation {
    /// The original Reflect method receives a typed array directly.
    /// Canonical integer indices convert exactly and cannot reach a proxy.
    fn indexed<H>(self, heap: &Heap<H>, index: usize) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let index = Length::new(index).ok_or(Fault::InvalidState)?;
        self.request(heap, ReflectKey::Index(index))
    }

    fn request<H>(self, heap: &Heap<H>, name: ReflectKey) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Get(owner, receiver) => reflect(
                heap,
                owner,
                Reflect::Get {
                    key: name,
                    receiver: Some(receiver),
                },
                (),
            ),
            Self::Has(owner) => reflect(heap, owner, Reflect::Has(name), ()),
        }
    }
}

/// Read the trap on the retained handler. A getter can revoke the proxy
/// while an operation is in progress, so the caller must retain both slots.
pub async fn lookup<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: ProxySlots,
    trap: ReflectMethod,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = Builtin::Reflect(trap).definition().name;
    let mut units = [0; "getOwnPropertyDescriptor".len()];
    let units = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
    for (dest, byte) in units.iter_mut().zip(name.bytes()) {
        *dest = u16::from(byte);
    }
    pin!(read_named(host, budget, heap, slots.handler, units)).await
}

/// Read an existing string or symbol key without allocating. An inherited
/// getter or intercepted internal method still sees the original receiver,
/// which may be a primitive.
pub fn read_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
    receiver: Value,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(receiver)?;
    let selection = jillclimb_access::select(host, budget, heap, target, key)?;
    read_selected(heap, selection, key, receiver)
}

/// Complete a funded prototype search with the original receiver, even
/// when the selected property belongs to a shared ancestor.
pub fn read_selected<H>(
    heap: &Heap<H>,
    selection: Selection,
    key: PropertyKey,
    receiver: Value,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    Read::selected(selection, receiver).key(heap, key)
}

/// Read a name borrowed from the heap. Only a proxy requiring a new
/// key returns `None`. The caller then releases the borrow, stages
/// the spelling and calls `read_key`. No guest code has run yet.
pub fn try_read_named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    units: &[u16],
) -> Result<Option<CallStep<()>>, Fault<H::Error>>
where
    H: HeapHost,
{
    let selection = jillclimb_access::select_named(host, budget, heap, target, units)?;
    let read = Read::selected(selection, Value::Object(target));
    Ok(match read.by_name(host, budget, heap, units)? {
        Named::Ready(step) => Some(step),
        Named::Unstored(_) => None,
    })
}

/// Read a named property with its original receiver. Inherited exotic
/// properties are read on the intercepted object by the VM so the relevant
/// proxy invariants or integer-indexed buffer checks still apply.
pub fn read_named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    units: &[u16],
) -> impl Future<Output = Result<CallStep<()>, Fault<H::Error>>>
where
    H: HeapHost,
{
    read_named_as(host, budget, heap, target, units, Value::Object(target))
}

/// A lookup starting at a primitive's prototype still passes the
/// primitive itself as the receiver to getters and proxy traps.
pub async fn read_named_as<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    units: &[u16],
    receiver: Value,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(receiver)?;
    let selection = jillclimb_access::select_named(host, budget, heap, target, units)?;
    pin!(Read::selected(selection, receiver).named(host, budget, heap, units)).await
}

/// Apply `GetV` to a string or symbol key. Each getter and protected
/// read receives the original value. The temporary wrapper cannot escape.
pub async fn read_key_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(selection) = pin!(jillclimb_access::select_v(
        host, budget, heap, receiver, key
    ))
    .await?
    else {
        return Ok(TYPE_ERROR);
    };
    Read::selected(selection, receiver).key(heap, key)
}

/// Apply `GetV` to a name. Even on an intercepted lookup the temporary
/// wrapper is gone before a new key is committed or a call is requested.
pub async fn read_named_v<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    units: &[u16],
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(selection) = pin!(jillclimb_access::select_named_v(
        host, budget, heap, receiver, units
    ))
    .await?
    else {
        return Ok(TYPE_ERROR);
    };
    pin!(Read::selected(selection, receiver).named(host, budget, heap, units)).await
}

/// Test presence without invoking getters. An indexed hit needs a fresh
/// buffer witness. The VM obtains it through the original `Reflect.has`.
pub fn has_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let selection = jillclimb_access::select(host, budget, heap, target, key)?;
    Read::presence(selection).key(heap, key)
}

/// Test a key formatted in scratch storage. The batch contains only the
/// new spelling. Only a scheduled proxy call can expose it to guest code.
pub fn has_staged<H>(
    host: &H,
    budget: &mut Budget,
    batch: Batch<'_, H>,
    target: ObjectId,
    name: StringId,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::String(name);
    let read = Read::presence(jillclimb_access::select(host, budget, &batch, target, key)?);
    read.staged(host, budget, batch, name)
}

/// Test presence by UTF-16 spelling. Ordinary hits, misses and invalid
/// integer indices require no key storage and never consult a getter.
pub async fn has_named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: ObjectId,
    units: &[u16],
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let selection = jillclimb_access::select_named(host, budget, heap, target, units)?;
    pin!(Read::presence(selection).named(host, budget, heap, units)).await
}

pub fn method<H>(heap: &Heap<H>, value: Value) -> Result<Method, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_value(value)?;
    if matches!(value, Value::Null | Value::Undefined) {
        Ok(Method::Absent)
    } else if let Value::Object(id) = value
        && heap.kind(id)?.is_callable()
    {
        Ok(Method::Trap(id))
    } else {
        Ok(Method::Invalid)
    }
}

/// Request an original internal method even if the public property was
/// changed. Nested proxies always return to the VM's dispatch loop.
pub fn reflect<H, R>(
    heap: &Heap<H>,
    target: ObjectId,
    request: Reflect,
    resume: R,
) -> Result<CallStep<R>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    let (method, args) = request.parts(target);
    Ok(CallStep::Call {
        callee: retained(heap, method)?,
        receiver: Value::Undefined,
        args,
        resume,
    })
}

/// Request `[[GetOwnProperty]]` without materializing an indexed data value.
pub fn own_attributes<H, R>(
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
    resume: R,
) -> Result<CallStep<R>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    query(heap, OwnQuery::Attributes, target, key, resume)
}

/// The original Reflect function supplies the realm and the metered frame.
pub fn query<H, R>(
    heap: &Heap<H>,
    query: OwnQuery,
    target: ObjectId,
    key: PropertyKey,
    resume: R,
) -> Result<CallStep<R>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    Ok(CallStep::Forward {
        callee: retained(heap, RetainedReflect::GetOwnPropertyDescriptor)?,
        receiver: Value::Undefined,
        new_target: None,
        args: Source::Own(query, target, key),
        resume,
    })
}

fn retained<H>(heap: &Heap<H>, method: RetainedReflect) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let callee = heap.intrinsic(method.intrinsic())?;
    if heap.kind(callee)? != ObjectKind::Builtin(Builtin::Reflect(method.method())) {
        return Err(Fault::InvalidState);
    }
    Ok(callee)
}

pub fn current<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<Current>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(element) = Element::from_reply(value) {
        budget.check(host)?;
        return Ok(Some(Current::Element(element)));
    }
    Ok(descriptor(host, budget, heap, value)?.map(Current::Descriptor))
}

pub fn attributes<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<Attributes>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(current(host, budget, heap, value)?.map(Current::attributes))
}

/// Decode only a fresh result from the original `Reflect.getOwnPropertyDescriptor`.
/// Inherited properties cannot add fields or cause further guest effects.
/// Guest-supplied descriptors must go through `ToPropertyDescriptor`.
pub fn descriptor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Option<Descriptor>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let Value::Object(id) = value else {
        return Err(Fault::InvalidState);
    };
    if heap.kind(id)? != ObjectKind::Ordinary {
        return Err(Fault::InvalidState);
    }
    let mut own = |name: &[u16]| match heap.own_units(host, budget, id, name)?.map(|d| d.kind) {
        Some(Kind::Data { value, .. }) => {
            heap.check_value(value)?;
            Ok(Some(value))
        }
        Some(Kind::Accessor { .. }) => Err(Fault::InvalidState),
        None => Ok(None),
    };
    let Some(Value::Boolean(enumerable)) = own(&b"enumerable".map(u16::from))? else {
        return Err(Fault::InvalidState);
    };
    let Some(Value::Boolean(configurable)) = own(&b"configurable".map(u16::from))? else {
        return Err(Fault::InvalidState);
    };
    let value = own(&b"value".map(u16::from))?;
    let writable = own(&b"writable".map(u16::from))?;
    let get = own(&b"get".map(u16::from))?;
    let set = own(&b"set".map(u16::from))?;
    let kind = if let (Some(value), Some(Value::Boolean(writable)), None, None) =
        (value, writable, get, set)
    {
        Kind::Data { value, writable }
    } else if let (None, None, Some(get), Some(set)) = (value, writable, get, set) {
        Kind::Accessor {
            get: accessor(heap, get)?,
            set: accessor(heap, set)?,
        }
    } else {
        return Err(Fault::InvalidState);
    };
    budget.check(host)?;
    Ok(Some(Descriptor {
        kind,
        enumerable,
        configurable,
    }))
}

fn accessor<H>(heap: &Heap<H>, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    if let Method::Trap(id) = method(heap, value)? {
        Ok(Some(id))
    } else {
        Err(Fault::InvalidState)
    }
}

/// Revocation fails before any trap or target operation. The message
/// must not consult the receiver or retain a scratch property name.
pub async fn revoked<H, R>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<CallStep<R>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    let message = jillclimb_error_object::Diagnostic::Type("cannot use a revoked proxy");
    let id = pin!(message.create(host, budget, heap)).await?;
    Ok(CallStep::Complete(BuiltinStep::Throw(Value::Object(id))))
}
