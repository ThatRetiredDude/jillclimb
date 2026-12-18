//! Host functions granted to individual objects in a running realm.
#![no_std]

use core::future::{Future, ready};
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{
    BindingError, BufferHost, BufferId, Buffers, MemoryId, MirrorId, MirrorTransfer, SharedPrefix,
};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_host_roots::{HandleId, OwnedValue, Retain};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, Value};

pub use jillclimb_bigint::BigInt;
pub use jillclimb_object_kind::ExtensionId;
pub use jillclimb_shared_object::{IsolatedShared, SharedArgument, SharedRequest};

/// Async services are disabled until explicitly implemented by the host
/// and installed by the embedder. A host error bypasses guest handlers.
pub trait ExtensionHost: HeapHost + BigIntHost + BufferHost {
    /// Return `None` to deny the request, even if the service was installed.
    fn extension(
        &self,
        _service: ExtensionId,
        _call: HostCall<'_, Self>,
    ) -> impl Future<Output = Result<Option<HostResult>, Self::Error>> + Send
    where
        Self: Sized,
    {
        ready(Ok(None))
    }
}

/// Defines a new, writable and configurable non-enumerable property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostBinding {
    /// A non-constructible method with this name and length.
    Function { arity: u32, service: ExtensionId },
    /// Opt in to a web host callable with the Annex B `[[IsHTMLDDA]]` slot.
    HtmlDda { service: ExtensionId },
    /// A new ordinary object with the original Object prototype.
    Object,
    /// A reference to the actual global object of this realm.
    Global,
    /// The realm's hidden `%AbstractModuleSource%` constructor. Exposing
    /// it grants no authority to load modules or create module sources.
    AbstractModuleSource,
}

impl HostBinding {
    /// UTF-8 byte length bounds UTF-16 units. Methods also need the
    /// property names "length" and "name", and their two descriptors.
    fn capacity<E>(self, name: &str) -> Result<(usize, usize), Fault<E>> {
        Ok(match self {
            Self::Function { .. } => (7, name.len().checked_add(10).ok_or(Fault::Overflow)?),
            Self::Object | Self::HtmlDda { .. } => (3, name.len()),
            Self::Global | Self::AbstractModuleSource => (2, name.len()),
        })
    }

    fn prepare<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        parent: ObjectId,
        name: &str,
    ) -> Result<Grant, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = batch.intern_str(host, budget, name)?;
        let key = PropertyKey::String(name);
        if batch.own(host, budget, parent, key)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let id = match self {
            Self::Global => batch.intrinsic(Intrinsic::Global)?,
            Self::AbstractModuleSource => batch.intrinsic(Intrinsic::AbstractModuleSource)?,
            Self::Object => {
                let proto = batch.intrinsic(Intrinsic::ObjectPrototype)?;
                batch.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?
            }
            Self::HtmlDda { service } => {
                let proto = batch.intrinsic(Intrinsic::ObjectPrototype)?;
                batch.create_object(
                    host,
                    budget,
                    ObjectKind::HtmlDda(Some(service)),
                    Some(proto),
                )?
            }
            Self::Function { arity, service } => {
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

        Ok(Grant {
            key,
            id,
            descriptor,
        })
    }

    /// Write only to a parent created by the current batch.
    fn attach<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        parent: ObjectId,
        name: &str,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let grant = self.prepare(host, budget, batch, parent, name)?;
        if !batch.define(host, budget, parent, grant.key, grant.descriptor.into())? {
            return Err(Fault::InvalidState);
        }
        Ok(grant.id)
    }
}

struct Grant {
    key: PropertyKey,
    id: ObjectId,
    descriptor: Descriptor,
}

/// Bindings explicitly granted to a new ECMAScript realm in this instance.
/// The new realm uses the instance's existing budget and job queue.
#[derive(Debug, Eq, PartialEq)]
pub struct RealmSetup {
    group: Option<&'static str>,
    bindings: Bindings,
    globals: Bindings,
    children: &'static [(&'static str, Bindings)],
}

impl RealmSetup {
    /// With a group name, install and return a new object on the global.
    /// Otherwise install the bindings directly on the returned global.
    pub const fn new(group: Option<&'static str>, bindings: Bindings) -> Self {
        Self {
            group,
            bindings,
            globals: &[],
            children: &[],
        }
    }

    /// Set additional bindings on the global, even when returning a group.
    #[must_use]
    pub const fn with_globals(mut self, globals: Bindings) -> Self {
        self.globals = globals;
        self
    }

    /// Set named ordinary objects on the returned object. Each child
    /// receives only the bindings listed alongside its name.
    #[must_use]
    pub const fn with_children(mut self, children: &'static [(&'static str, Bindings)]) -> Self {
        self.children = children;
        self
    }

    /// Heap slots and UTF-16 units to reserve in addition to bootstrap.
    pub fn capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: Host,
    {
        let (mut slots, mut units) = (0usize, 0usize);
        self.visit(host, budget, (), |_, (), name, binding| {
            let (objects, text) = binding.capacity(name)?;
            slots = slots.checked_add(objects).ok_or(Fault::Overflow)?;
            units = units.checked_add(text).ok_or(Fault::Overflow)?;
            Ok(())
        })?;
        Ok((slots, units))
    }

    /// The active realm's global and intrinsics must belong to this batch.
    /// On failure the caller must discard the batch, including bootstrap.
    pub fn install<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let global = batch.intrinsic(Intrinsic::Global)?;
        self.visit(host, budget, global, |budget, parent, name, binding| {
            binding.attach(host, budget, batch, parent, name)
        })
    }

    /// Planning and installation visit the same properties in order,
    /// including the group and every empty child object.
    fn visit<H, T>(
        &self,
        host: &H,
        budget: &mut Budget,
        global: T,
        mut define: impl FnMut(&mut Budget, T, &str, HostBinding) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>>
    where
        H: Host,
        T: Copy,
    {
        budget.check(host)?;
        let mut add = |target, name, binding| {
            budget.charge(host, Resource::Fuel, 1)?;
            define(budget, target, name, binding)
        };
        for &(name, binding) in self.globals {
            add(global, name, binding)?;
        }
        let parent = match self.group {
            Some(name) => add(global, name, HostBinding::Object)?,
            None => global,
        };
        for &(name, binding) in self.bindings {
            add(parent, name, binding)?;
        }
        for &(name, bindings) in self.children {
            let child = add(parent, name, HostBinding::Object)?;
            for &(key, binding) in bindings {
                add(child, key, binding)?;
            }
        }
        budget.check(host)?;
        Ok(parent)
    }
}

type Bindings = &'static [(&'static str, HostBinding)];

pub struct Service<'a, E> {
    pub id: Option<ExtensionId>,
    pub roots: Option<&'a dyn Retain<E>>,
}

/// Scoped access during a host call. Retained handles are valid only
/// in the originating realm. The host must bound its own external work.
pub struct HostCall<'a, H: ExtensionHost> {
    heap: &'a Heap<H>,
    integers: &'a BigInts<H>,
    host: &'a H,
    buffers: &'a mut Buffers<H>,
    pending: &'a mut Option<SharedRequest>,
    roots: Option<&'a dyn Retain<H::Error>>,
    room: &'a mut usize,
    receiver: Value,
    args: &'a [Value],
}

impl<H: ExtensionHost> HostCall<'_, H> {
    /// Keep a callback argument or receiver. Persist the returned handle
    /// to hold it beyond this callback, then claim it on the issuing realm.
    pub fn retain(&mut self, value: Value) -> Result<OwnedValue<'_>, Fault<H::Error>> {
        check_value(self.heap, self.integers, value)?;
        let (root, delta) = self
            .roots
            .ok_or(Fault::InvalidState)?
            .retain(value, *self.room)?;
        *self.room = self.room.checked_sub(delta).ok_or(Fault::InvalidState)?;
        Ok(root)
    }

    /// Resolve a host-held identity without re-entering the running realm.
    pub fn resolve(&self, id: HandleId) -> Result<Value, Fault<H::Error>> {
        self.roots.ok_or(Fault::InvalidState)?.resolve(id)
    }

    pub const fn receiver(&self) -> Value {
        self.receiver
    }

    pub const fn arguments(&self) -> &[Value] {
        self.args
    }

    /// Resolve an original intrinsic in an argument object's associated
    /// realm. Unlike `GetFunctionRealm`, this does not inspect proxy targets.
    /// Keep these handles private: intrinsics carry their realm's authority.
    pub fn associated_intrinsic(
        &self,
        index: usize,
        intrinsic: RealmIntrinsic,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let realm = self.heap.realm_of(object)?;
        self.heap.intrinsic_in(realm, intrinsic.into()).map(Some)
    }

    /// Check the buffer or view brand without reading its storage. A
    /// resizable view can change bounds between conversion and `bytes`.
    pub fn is_buffer_source(&self, index: usize) -> Result<bool, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(false);
        };
        Ok(matches!(
            self.heap.kind(object)?,
            ObjectKind::ArrayBuffer(_)
                | ObjectKind::TypedArray { .. }
                | ObjectKind::DataView { .. }
        ))
    }

    /// Borrow exactly the bytes of a direct, realm-local `BufferSource`.
    /// Never follow proxies, consult properties or expose external storage.
    pub fn bytes(&self, index: usize) -> Result<Option<&[u8]>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let kind = self.heap.kind(object)?;
        let buffer = if let ObjectKind::TypedArray { buffer, .. }
        | ObjectKind::DataView { buffer, .. } = kind
        {
            buffer
        } else {
            object
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(buffer)? else {
            return Ok(None);
        };
        if self.buffers.shared_id(self.host, id)?.is_some() {
            return Ok(None);
        }
        let (shape, bytes) = self.buffers.get(id)?;
        if shape.is_detached() {
            return Ok(Some(&[]));
        }
        let bounds = if let ObjectKind::TypedArray { view, .. } = kind {
            view.bounds(shape)
        } else if let ObjectKind::DataView { view, .. } = kind {
            view.bounds(shape)
        } else {
            return Ok(Some(bytes));
        };
        Ok(bounds.ok().and_then(|r| bytes.get(r)))
    }

    fn buffer_id(&self, index: usize) -> Result<BufferId, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(object)? else {
            return Err(Fault::InvalidState);
        };
        Ok(id)
    }

    /// Return the storage identity and current argument identity without
    /// invoking guest code. Shared prefixes retain the original owner.
    pub fn mirror_id(&self, index: usize) -> Result<MirrorId, Fault<H::Error>> {
        self.buffers.mirror_id(self.buffer_id(index)?)
    }

    /// Release the detach key only for this memory's private buffer.
    pub fn release_mirror(
        &mut self,
        index: usize,
        memory: MemoryId,
    ) -> Result<(), Fault<H::Error>> {
        self.buffers.release_mirror(self.buffer_id(index)?, memory)
    }

    /// Transfer bytes for a trusted extension that owns a fixed buffer.
    pub fn sync_buffer(
        &mut self,
        index: usize,
        shared: bool,
        memory: MemoryId,
        transfer: MirrorTransfer<'_>,
    ) -> Result<(), Fault<H::Error>> {
        self.buffers
            .sync(self.buffer_id(index)?, shared, memory, transfer)
    }

    /// Writes require an explicitly supplied, mutable, local `ArrayBuffer`.
    pub fn bytes_mut(&mut self, index: usize) -> Result<Option<&mut [u8]>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(object)? else {
            return Ok(None);
        };
        if self.buffers.shape(self.host, id)?.is_shared() {
            return Ok(None);
        }
        let (shape, bytes) = self.buffers.get_mut(id)?;
        Ok((!shape.is_detached() && !shape.is_immutable()).then_some(bytes))
    }

    /// Inspect a direct shared buffer argument without following proxies or
    /// invoking guest properties. Dormant or revoked grants remain denied.
    pub fn shared_buffer(
        &mut self,
        index: usize,
    ) -> Result<Option<SharedArgument<'_>>, Fault<H::Error>> {
        SharedArgument::get(
            self.host,
            self.heap,
            self.buffers,
            self.args,
            index,
            self.pending,
        )
    }

    /// Read exact UTF-16 units, including any unpaired surrogate.
    pub fn string(&self, id: StringId) -> Result<&[u16], Fault<H::Error>> {
        self.heap.string(id)
    }

    /// Borrow the sign and little-endian magnitude of an integer. Zero
    /// has an empty magnitude. The view cannot outlive this host call.
    pub fn bigint(&self, id: BigIntId) -> Result<BigInt<'_>, Fault<H::Error>> {
        self.integers.get(id)
    }
}

/// The subset of original intrinsics an extension may use for realm-sensitive
/// operations. Looking them up must not consult a mutable global property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealmIntrinsic {
    ObjectPrototype,
    ErrorPrototype,
    TypeError,
    ReflectApply,
    BigIntAsIntN,
    MathMax,
    ReflectGet,
    Object,
    FunctionPrototype,
    Proxy,
    Array,
    Error,
}

impl From<RealmIntrinsic> for Intrinsic {
    fn from(value: RealmIntrinsic) -> Self {
        match value {
            RealmIntrinsic::ObjectPrototype => Self::ObjectPrototype,
            RealmIntrinsic::ErrorPrototype => Self::ErrorPrototype,
            RealmIntrinsic::TypeError => Self::TypeError,
            RealmIntrinsic::ReflectApply => Self::ReflectApply,
            RealmIntrinsic::BigIntAsIntN => Self::BigIntAsIntN,
            RealmIntrinsic::MathMax => Self::MathMax,
            RealmIntrinsic::ReflectGet => Self::ReflectGet,
            RealmIntrinsic::Object => Self::Object,
            RealmIntrinsic::FunctionPrototype => Self::FunctionPrototype,
            RealmIntrinsic::Proxy => Self::Proxy,
            RealmIntrinsic::Array => Self::Array,
            RealmIntrinsic::Error => Self::Error,
        }
    }
}

/// Explicit completion or a request for an operation in the active
/// realm. All handles must belong to this running instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostResult {
    Return(Value),
    Throw(Value),
    /// Resolve the original intrinsic in the function's realm, following
    /// bound and proxy targets without invoking guest code. Only expose
    /// this through a private, trusted binding: intrinsics carry authority.
    FunctionIntrinsic {
        function: ObjectId,
        intrinsic: RealmIntrinsic,
    },
    /// Compact storage and release spare capacity under the active budget.
    /// Every published handle remains a root, so unreachable objects and
    /// cycles can survive collection.
    CollectGarbage,
    /// Drain ready Promise jobs on the active guest stack. If the next
    /// job needs a call slot and none is available, return normally and
    /// leave that job at the front of the queue. A parked body can resume
    /// at the limit. Its attempts to make new calls can throw a `RangeError`.
    /// This never performs an import, polls an agent or re-enters the interpreter.
    /// While async modules are pending, leave all jobs on the queue so
    /// the outer scheduler can advance their parents after each job.
    RunPromiseJobs,
    /// Throw a new intrinsic error in the running realm.
    Error(ErrorKind),
    /// Evaluate a script in the existing global environment. Requires the
    /// host's string-compilation grant and uses the active realm budget.
    EvaluateScript(StringId),
    /// Install and return a fresh global or its named group. Requires
    /// `SecondaryRealmPermission`. Instance-wide services, resources
    /// and guest identities remain shared. Only explicit bindings are added.
    CreateRealm(&'static RealmSetup),
    /// Bind one isolated shared array buffer argument to a live host grant.
    /// Return that object to the guest. No data is copied into other agents.
    BindShared(SharedRequest),
    /// Group successive fixed, isolated shared buffers. Indices refer
    /// only to direct arguments of the active call.
    AliasLocalShared {
        previous: Option<SharedPrefix<usize>>,
        next: usize,
    },
    /// Detach an ordinary `ArrayBuffer` after the host call finishes.
    /// An absent key is distinct from a present `undefined`.
    DetachArrayBuffer {
        buffer: Value,
        key: Option<Value>,
    },
}

/// A single observation under the realm lock. Handles stay local to
/// that realm. Properties and prototypes carry no brand or authority.
#[derive(Clone, Copy, Debug)]
pub struct OrdinaryProperty {
    prototype: Option<ObjectId>,
    function: bool,
    value: OwnValue,
}

impl OrdinaryProperty {
    pub const fn prototype(self) -> Option<ObjectId> {
        self.prototype
    }

    pub const fn is_function(self) -> bool {
        self.function
    }

    pub const fn value(self) -> OwnValue {
        self.value
    }
}

/// An accessor is reported without revealing its functions or calling them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnValue {
    Absent,
    Accessor,
    Data(Value),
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
    if heap.realm_of(parent)? != heap.realm() {
        return Err(Fault::InvalidState);
    }
    let (slots, units) = binding.capacity(name)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let grant = binding.prepare(host, budget, &mut batch, parent, name)?;
    budget.check(host)?;
    if !batch.commit_define(host, budget, parent, grant.key, grant.descriptor.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(grant.id)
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
    let mut kind = heap.kind(id)?;
    let (ObjectKind::HostFunction(grant) | ObjectKind::HtmlDda(grant)) = &mut kind else {
        return Err(Fault::InvalidState);
    };
    *grant = service;
    heap.batch().commit_kind(host, budget, id, kind)
}

/// Offer direct data only. Do not read a proxy target, follow a
/// prototype, invoke an accessor or intern an absent key.
pub fn inspect_ordinary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    object: ObjectId,
    key: &[u16],
) -> Result<Option<OrdinaryProperty>, Fault<H::Error>>
where
    H: ExtensionHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let kind = heap.kind(object)?;
    let function = matches!(kind, ObjectKind::Function { .. });
    if !function && !matches!(kind, ObjectKind::Ordinary | ObjectKind::Error) {
        budget.check(host)?;
        return Ok(None);
    }
    let prototype = heap.prototype(object)?;
    if let Some(id) = prototype {
        heap.kind(id)?;
    }
    let value = match heap.own_units(host, budget, object, key)? {
        Some(Descriptor {
            kind: Kind::Data { value, .. },
            ..
        }) => {
            check_value(heap, integers, value)?;
            OwnValue::Data(value)
        }
        Some(_) => OwnValue::Accessor,
        None => OwnValue::Absent,
    };
    budget.check(host)?;
    Ok(Some(OrdinaryProperty {
        prototype,
        function,
        value,
    }))
}

/// Check inputs on entry to the realm and again before calling a host
/// service. Charge only through the first invalid receiver or argument.
pub fn check_inputs<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    receiver: Value,
    args: &[Value],
) -> Result<(), Fault<H::Error>>
where
    H: ExtensionHost,
{
    for &value in core::iter::once(&receiver).chain(args) {
        budget.charge(host, Resource::Fuel, 1)?;
        check_value(heap, integers, value)?;
    }
    Ok(())
}

/// Invoke the service read from the callee's live internal slot.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    buffers: &mut Buffers<H>,
    service: Service<'_, H::Error>,
    call: Call<'_>,
) -> Result<HostResult, Fault<H::Error>>
where
    H: ExtensionHost,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(HostResult::Error(ErrorKind::Type));
    }
    let roots = service.roots;
    let service = service
        .id
        .ok_or(Fault::MissingCapability(Capability::Extension))?;
    check_inputs(host, budget, heap, integers, call.receiver, call.args)?;
    let check_value = |value| check_value(heap, integers, value);
    let mut pending = None;
    let available = jillclimb_host_roots::room(budget);
    let mut room = available;
    let view = HostCall {
        room: &mut room,
        roots,
        heap,
        integers,
        host,
        buffers,
        pending: &mut pending,
        receiver: call.receiver,
        args: call.args,
    };
    let result = pin!(budget.host_call(host, || host.extension(service, view))).await?;
    if room != available {
        budget.charge(
            host,
            Resource::MemoryBytes,
            available.checked_sub(room).ok_or(Fault::InvalidState)?,
        )?;
    }
    let result = result.ok_or(Fault::MissingCapability(Capability::Extension))?;
    match result {
        HostResult::Return(value) | HostResult::Throw(value) => check_value(value)?,
        HostResult::FunctionIntrinsic {
            function,
            intrinsic,
        } => {
            check_value(Value::Object(function))?;
            if !heap.kind(function)?.is_callable() {
                return Ok(HostResult::Error(ErrorKind::Type));
            }
            let realm = jillclimb_function_realm::get_funded(host, budget, heap, function).await?;
            let Some(realm) = realm else {
                return Ok(HostResult::Error(ErrorKind::Type));
            };
            let id = heap.intrinsic_in(realm, intrinsic.into())?;
            return Ok(HostResult::Return(Value::Object(id)));
        }
        HostResult::Error(_)
        | HostResult::CreateRealm(_)
        | HostResult::CollectGarbage
        | HostResult::RunPromiseJobs => {}
        HostResult::BindShared(request) => {
            // A cached response cannot authorize a later call. Publication
            // rechecks the argument and the current backing separately.
            if pending != Some(request) {
                return Err(Fault::SharedBinding(BindingError::WrongArgument));
            }
        }
        HostResult::AliasLocalShared { previous, next } => {
            let buffer = |i: usize| {
                let Some(&Value::Object(o)) = call.args.get(i) else {
                    return Err(Fault::InvalidState);
                };
                let ObjectKind::ArrayBuffer(id) = heap.kind(o)? else {
                    return Err(Fault::InvalidState);
                };
                Ok(id)
            };
            let previous = match previous {
                Some(SharedPrefix::Local(i)) => Some(SharedPrefix::Local(buffer(i)?)),
                Some(SharedPrefix::Mirror(i, m)) => Some(SharedPrefix::Mirror(buffer(i)?, m)),
                None => None,
            };
            let next = buffer(next)?;
            if let Some(SharedPrefix::Local(id) | SharedPrefix::Mirror(id, _)) = previous {
                budget
                    .charge_fuel(host, buffers.shape(host, id)?.byte_length())
                    .await?;
            }
            buffers.bind_local_shared(budget, previous, next)?;
            return Ok(HostResult::Return(Value::Undefined));
        }
        HostResult::EvaluateScript(source) => check_value(Value::String(source))?,
        HostResult::DetachArrayBuffer { buffer, key } => {
            check_value(buffer)?;
            if let Some(key) = key {
                check_value(key)?;
            }
        }
    }
    budget.check(host)?;
    Ok(result)
}

fn check_value<H>(
    heap: &Heap<H>,
    integers: &BigInts<H>,
    value: Value,
) -> Result<(), Fault<H::Error>>
where
    H: ExtensionHost,
{
    if let Value::BigInt(id) = value {
        integers.get(id)?;
        Ok(())
    } else {
        heap.check_value(value)
    }
}
