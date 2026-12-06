//! Host functions granted to individual objects in a running realm.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, ready};

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Capability, Fault, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, StringId, Value};

pub use object_kind::ExtensionId;

/// Async services are disabled until explicitly implemented by the host
/// and installed by the embedder. A host error bypasses guest handlers.
pub trait ExtensionHost: HeapHost {
    /// Return `None` to deny the request, even if the service was installed.
    fn extension(
        &self,
        _service: ExtensionId,
        _call: HostCall<'_, Self>,
    ) -> impl Future<Output = Result<Option<HostResult>, Self::Error>>
    where
        Self: Sized,
    {
        ready(Ok(None))
    }
}

/// Defines a new, writable and configurable non-enumerable property.
#[derive(Clone, Copy, Debug)]
pub enum HostBinding {
    /// A non-constructible method with this name and length.
    Function { arity: u32, service: ExtensionId },
    /// A new ordinary object with the original Object prototype.
    Object,
    /// A reference to the actual global object of this realm.
    Global,
}

/// Read-only access during a host call. Retained handles are valid only
/// in the originating realm. The host must bound its own external work.
pub struct HostCall<'a, H: HeapHost> {
    heap: &'a Heap<H>,
    receiver: Value,
    args: &'a [Value],
}

impl<H: HeapHost> HostCall<'_, H> {
    pub const fn receiver(&self) -> Value {
        self.receiver
    }

    pub const fn arguments(&self) -> &[Value] {
        self.args
    }

    /// Read exact UTF-16 units, including any unpaired surrogate.
    pub fn string(&self, id: StringId) -> Result<&[u16], Fault<H::Error>> {
        self.heap.string(id)
    }
}

/// Explicit guest completion. Use only references from this realm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostResult {
    Return(Value),
    Throw(Value),
}

/// Stage a binding and its metadata before publishing the final property.
/// Refuse to replace existing own properties or mutate exotic objects.
pub async fn install<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    parent: Option<ObjectId>,
    name: &str,
    binding: HostBinding,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let global = heap.intrinsic(Intrinsic::Global)?;
    let parent = parent.unwrap_or(global);
    if !matches!(heap.kind(parent)?, ObjectKind::Ordinary) || !heap.extensible(parent)? {
        return Err(Fault::InvalidState);
    }
    let (slots, units) = match binding {
        // Name, function, "name" and "length", two descriptors and the binding.
        HostBinding::Function { .. } => (7, name.len().checked_add(10).ok_or(Fault::Overflow)?),
        HostBinding::Object => (3, name.len()),
        HostBinding::Global => (2, name.len()),
    };
    heap.reserve(host, budget, slots, units).await?;
    let mut batch = heap.batch();
    let name = batch.intern_str(host, budget, name)?;
    let key = PropertyKey::String(name);
    if batch.own(host, budget, parent, key)?.is_some() {
        return Err(Fault::InvalidState);
    }
    let id = match binding {
        HostBinding::Global => global,
        HostBinding::Object => {
            let proto = batch.intrinsic(Intrinsic::ObjectPrototype)?;
            batch.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?
        }
        HostBinding::Function { arity, service } => {
            let proto = batch.intrinsic(Intrinsic::FunctionPrototype)?;
            let kind = ObjectKind::HostFunction(Some(service));
            let id = batch.create_object(host, budget, kind, Some(proto))?;
            for (label, value) in [
                ("length", Value::Number(f64::from(arity))),
                ("name", Value::String(name)),
            ] {
                let label = batch.intern_str(host, budget, label)?;
                let descriptor = Descriptor {
                    configurable: true,
                    enumerable: false,
                    kind: Kind::Data {
                        value,
                        writable: false,
                    },
                };
                if !batch.define(
                    host,
                    budget,
                    id,
                    PropertyKey::String(label),
                    descriptor.into(),
                )? {
                    return Err(Fault::InvalidState);
                }
            }
            id
        }
    };
    let descriptor = Descriptor {
        enumerable: false,
        ..Descriptor::data(Value::Object(id))
    };
    budget.check(host)?;
    if !batch.commit_define(host, budget, parent, key, descriptor.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(id)
}

/// Bind or revoke a host function by its identity. This affects all aliases.
pub fn bind<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    service: Option<ExtensionId>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if !matches!(heap.kind(id)?, ObjectKind::HostFunction(_)) {
        return Err(Fault::InvalidState);
    }
    heap.batch()
        .commit_kind(host, budget, id, ObjectKind::HostFunction(service))
}

/// Invoke the service read from the callee's live internal slot.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    service: Option<ExtensionId>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: ExtensionHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let service = service.ok_or(Fault::MissingCapability(Capability::Extension))?;
    for value in core::iter::once(call.receiver).chain(call.args.iter().copied()) {
        budget.charge(host, Resource::Fuel, 1)?;
        // TODO(anp) allow BigInt once the VM validates its separate store.
        if matches!(value, Value::BigInt(_)) {
            return Err(Fault::Unsupported);
        }
        heap.check_value(value)?;
    }
    let view = HostCall {
        heap,
        receiver: call.receiver,
        args: call.args,
    };
    let result = budget
        .host_call(host, || host.extension(service, view))
        .await?
        .ok_or(Fault::MissingCapability(Capability::Extension))?;
    let (HostResult::Return(value) | HostResult::Throw(value)) = result;
    heap.check_value(value)?;
    if matches!(value, Value::BigInt(_)) {
        return Err(Fault::InvalidState);
    }
    budget.check(host)?;
    Ok(match result {
        HostResult::Return(value) => BuiltinStep::Return(value),
        HostResult::Throw(value) => BuiltinStep::Throw(value),
    })
}
