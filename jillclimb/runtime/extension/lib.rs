//! Host functions granted to individual objects in a running realm.
#![no_std]

use core::convert::Infallible;
use core::future::{Future, ready};
use core::ops::ControlFlow;
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_buffers::{
    BindError, BoundMirror, BoundRetirement, BufferHost, BufferId, Buffers, LocalWrite, MemoryId,
    MirrorId, MirrorRequest, SharedId, SharedPrefix,
};
use jillclimb_call::{Arguments, ErrorKind, Source};
use jillclimb_coerce::PropertyName;
use jillclimb_collection::{CollectionAccess, CollectionId, Collections, Kind as CollectionKind};
use jillclimb_heap::{
    Batch, Generate, Heap, HeapHost, HostCallable, Integrity, Keys, ObjectKind, ProxyKind,
    ProxySlots, Strings, UnitWriter, snapshot_keys,
};
use jillclimb_host_roots::{OwnedValue, PendingService, Publication, Retain};
use jillclimb_host_value::{ObjectHandle, ValueHandle, issue, local, property_key, resolve};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource, Stop};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::RootKey;
use jillclimb_typed_array::Buffer;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, RealmId, StringId, Value};

pub use jillclimb_bigint::BigInt;
pub use jillclimb_frame_slots::ArgumentSlots;
pub use jillclimb_heap::{ExtensionOwner, ExtensionOwners};
pub use jillclimb_host_value::{Epoch, PropertyKeyHandle};
pub use jillclimb_object_kind::{ExtensionId, HostFunctionKey};

// A function, its name, two metadata keys and two descriptors.
const FUNCTION_SLOTS: usize = 6;
const FUNCTION_KEYS: usize = "length".len() + "name".len();

/// Async services are disabled until explicitly implemented by the host
/// and installed by the embedder. A host error bypasses guest handlers.
pub trait ExtensionHost:
    HeapHost + BigIntHost + BufferHost + CollectionAccess<CollectionError = <Self as Host>::Error>
{
    /// Stateful services that retain guest slots require one identity per heap.
    const OWNERS: Option<&'static ExtensionOwners> = None;

    /// Opt a trusted binding into constructing guest objects and scheduling
    /// callbacks. Native code must keep raw slots local to one invocation.
    /// Use owned roots and re-resolve them across guest calls or collection.
    fn native_service(&self, _service: ExtensionId) -> bool {
        false
    }

    /// Return `None` to deny the request, even if the service was installed.
    fn extension(
        _request: HostDispatch<'_, Self>,
    ) -> impl Future<Output = Result<Option<HostResult<'_, Self>>, Self::Error>> + Send
    where
        Self: Sized,
    {
        ready(Ok(None))
    }
}
/// Defines a new, writable and configurable non-enumerable property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostBinding {
    /// A function with this name and length. Call-only unless installed
    /// with `Realm::install_constructor`.
    Function { arity: u32, service: ExtensionId },
    /// Like `Function`, with an immutable, guest-inaccessible key for restore.
    KeyedFunction {
        arity: u32,
        service: ExtensionId,
        key: HostFunctionKey,
    },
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

/// A plain or keyed function suitable for private extension installation.
#[derive(Clone, Copy)]
pub struct InitializerBinding(HostBinding);

/// Only a plain or keyed function can back a constructible host method.
pub enum Installation {
    Binding(HostBinding),
    Constructor(InitializerBinding, u32),
}

impl HostBinding {
    pub const fn initializer(self) -> Option<InitializerBinding> {
        match self {
            Self::Function { .. } | Self::KeyedFunction { .. } => Some(InitializerBinding(self)),
            Self::HtmlDda { .. } | Self::Object | Self::Global | Self::AbstractModuleSource => None,
        }
    }

    /// UTF-8 byte length bounds UTF-16 units. Methods also need the
    /// property names "length" and "name", and their two descriptors.
    fn capacity<E>(self, name: &str) -> Result<(usize, usize), Fault<E>> {
        Ok(match self {
            Self::Function { .. } | Self::KeyedFunction { .. } => (
                FUNCTION_SLOTS + 1,
                name.len()
                    .checked_add(FUNCTION_KEYS)
                    .ok_or(Fault::Overflow)?,
            ),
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
        constructor: Option<u32>,
    ) -> Result<Grant, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = batch.intern_str(host, budget, name)?;
        let key = PropertyKey::String(name);
        if batch.own(host, budget, parent, key)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let mut private_grant = None;
        let id = match self {
            Self::Global => batch.intrinsic(Intrinsic::Global)?,
            Self::AbstractModuleSource => batch.intrinsic(Intrinsic::AbstractModuleSource)?,
            Self::Object => {
                let proto = batch.intrinsic(Intrinsic::ObjectPrototype)?;
                batch.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?
            }
            Self::HtmlDda { service } => {
                batch.create_host_function(host, budget, HostCallable::HtmlDda, service)?
            }
            Self::Function { arity, service } | Self::KeyedFunction { arity, service, .. } => {
                let kind = if let Self::KeyedFunction { key, .. } = self {
                    HostCallable::Keyed(key)
                } else {
                    HostCallable::Function
                };
                let binding = batch.create_host_function(host, budget, kind, service)?;
                if let Some(method) = constructor {
                    // Keep the live service on the grant so bound aliases and
                    // restored methods follow the same checks as NativeCall::method.
                    private_grant = Some(binding);
                    let kind = ObjectKind::host_method(binding, parent, method, true);
                    create_function(host, budget, batch, kind, name, arity)?
                } else {
                    define_function_properties(host, budget, batch, binding, name, arity)?;
                    binding
                }
            }
        };
        let descriptor = Descriptor {
            enumerable: false,
            ..Descriptor::data(Value::Object(id))
        };

        Ok(Grant {
            key,
            id: private_grant.unwrap_or(id),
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
        let grant = self.prepare(host, budget, batch, parent, name, None)?;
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
    /// Only a complete setup returns the batch for publication. Failure
    /// rolls back bootstrap along with any grants already installed.
    pub fn install<'a, H>(
        &self,
        host: &H,
        budget: &mut Budget,
        mut batch: Batch<'a, H>,
    ) -> Result<(Batch<'a, H>, ObjectId), Fault<H::Error>>
    where
        H: HeapHost,
    {
        batch.funded(budget)?;
        let global = batch.intrinsic(Intrinsic::Global)?;
        let result = self.visit(host, budget, global, |budget, parent, name, binding| {
            binding.attach(host, budget, &mut batch, parent, name)
        })?;
        Ok((batch, result))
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

/// Attributes of an own data property on a new host-created object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostAttributes {
    pub writable: bool,
    pub configurable: bool,
    pub enumerable: bool,
}

impl HostAttributes {
    pub const FIXED: Self = Self {
        writable: false,
        configurable: false,
        enumerable: false,
    };
    pub const PROPERTY: Self = Self {
        writable: true,
        configurable: true,
        enumerable: false,
    };
    pub const DATA: Self = Self {
        enumerable: true,
        ..Self::PROPERTY
    };
}

pub enum HostKey<'a> {
    Name(&'a str),
    Interned(PropertyKey),
    Index(u32),
}

impl<'a> From<&'a str> for HostKey<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

impl From<u32> for HostKey<'_> {
    fn from(index: u32) -> Self {
        Self::Index(index)
    }
}

impl From<StringId> for HostKey<'_> {
    fn from(key: StringId) -> Self {
        Self::Interned(PropertyKey::String(key))
    }
}

impl From<jillclimb_value::SymbolId> for HostKey<'_> {
    fn from(key: jillclimb_value::SymbolId) -> Self {
        Self::Interned(PropertyKey::Symbol(key))
    }
}

/// The VM retains the first result-construction fault. On this signal the
/// host can return `Ok(None)` or propagate its own error. Neither masks
/// the original interpreter failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputError;

/// Private state for one guest call. Keep larger work records on the
/// metered guest heap. The VM never passes the state to the callee.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostResume {
    pub step: u32,
    pub state: Value,
}

/// Fixed arguments or an object read with `CreateListFromArrayLike`.
/// Reading its length or elements can run guest code and throw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostArguments {
    None,
    One(Value),
    Two([Value; 2]),
    Three([Value; 3]),
    ArrayLike(ObjectId),
}

impl From<HostArguments> for Source {
    fn from(args: HostArguments) -> Self {
        Self::Values(match args {
            HostArguments::None => Arguments::None,
            HostArguments::One(value) => Arguments::One(value),
            HostArguments::Two(values) => Arguments::Two(values),
            HostArguments::Three(values) => Arguments::Three(values),
            HostArguments::ArrayLike(id) => return Self::ArrayLike(id),
        })
    }
}

/// Guest execution releases the host borrow. Resume only the service and
/// stores that issued this request, even with matching keys and payers.
#[derive(Clone, Copy)]
pub struct PendingCall(jillclimb_heap::PendingGetter<PendingIntegers<Callback>>);

impl core::fmt::Debug for PendingCall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PendingCall { .. }")
    }
}

#[derive(Clone, Copy)]
struct Callback {
    authority: Authority,
    callee: ObjectId,
    service: ExtensionId,
    state: HostResume,
    receiver: Value,
    new_target: Option<ObjectId>,
    arguments: jillclimb_frame_slots::Saved<usize>,
}

impl PendingCall {
    fn enter<H>(
        self,
        heap: &Heap<H>,
        integers: &BigInts<H>,
        call: HostFrame<'_>,
    ) -> Result<Callback, Fault<H::Error>>
    where
        H: ExtensionHost,
    {
        let saved = self.0.enter(heap)?.enter(integers)?;
        let (argc, args) = saved
            .arguments
            .enter(call.args)
            .ok_or(Fault::InvalidState)?;
        if !call.receiver.same_value(saved.receiver)
            || call.new_target != saved.new_target
            || args.len() != argc
        {
            return Err(Fault::InvalidState);
        }
        Ok(saved)
    }
}

impl Callback {
    fn suspend<H>(
        self,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
    ) -> Result<PendingCall, Fault<H::Error>>
    where
        H: ExtensionHost,
    {
        check_value(heap, integers, self.state.state)?;
        Ok(PendingCall(heap.suspend_getter(integers.suspend(self)?)?))
    }

    fn builtin<H>(
        self,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        builtin: HostBuiltin,
        value: Value,
    ) -> Result<Reply, Fault<H::Error>>
    where
        H: ExtensionHost,
    {
        check_value(heap, integers, value)?;
        Ok(Reply::Complete(Completion::CallBuiltin {
            builtin,
            value,
            resume: self.suspend(heap, integers)?,
        }))
    }
}

/// A binding may invoke built-ins without receiving native heap access.
#[derive(Clone, Copy)]
enum Authority {
    Binding,
    Native(Option<climb_identity::Identity>),
}

#[derive(Clone, Copy)]
enum Entry {
    Binding,
    BindingResume,
    Method,
    Resume,
}

impl Entry {
    const fn needs_native(self) -> bool {
        match self {
            Self::Method | Self::Resume => true,
            Self::Binding | Self::BindingResume => false,
        }
    }
}

/// The live arguments of a native dispatch. Resume on the same frame
/// after guest execution, even if its backing storage has moved.
#[derive(Clone, Copy)]
pub struct HostFrame<'a> {
    pub receiver: Value,
    pub new_target: Option<ObjectId>,
    pub args: ArgumentSlots<'a>,
}

/// Original callee or the admitted continuation and its guest completion.
pub enum Target {
    Initialize(InstallEntry),
    Start(ObjectId),
    Resume(PendingCall, Result<Value, Value>),
}

/// Only a consumed private initializer may enter installation.
pub struct InstallEntry(ObjectId);

#[derive(Clone, Copy)]
enum NativeEntry {
    Call,
    Install,
    Anchored,
    Issued,
}

pub struct HostStores<'a, H: ExtensionHost> {
    pub integers: &'a mut BigInts<H>,
    pub buffers: &'a mut Buffers<H>,
    pub collections: &'a mut Collections<H>,
    pub roots: Option<&'a dyn Retain<H::Error>>,
    /// Use a separate epoch for each heap and renew it before moving slots.
    pub epoch: Epoch,
}

impl<H: ExtensionHost> HostStores<'_, H> {
    /// Check live stores without assigning a root table to this heap.
    fn check(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>> {
        heap.funded(budget)?;
        self.integers.check_account(budget)?;
        self.buffers.check_payer(budget)?;
        heap.check_buffers(self.buffers)?;
        self.collections.check_payer(budget)?;
        heap.check_collections(self.collections)
    }

    fn check_roots(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>> {
        if let Some(roots) = self.roots {
            heap.check_roots(budget, &roots.binding()?)?;
        }
        Ok(())
    }

    /// Select the current grant and bind the admitted call without suspending.
    fn admit(
        &self,
        host: &H,
        heap: &mut Heap<H>,
        budget: &mut Budget,
        entry: Entry,
        service: ExtensionId,
    ) -> Result<(bool, OutputOrigin), Fault<H::Error>> {
        let native = !matches!(entry, Entry::BindingResume) && host.native_service(service);
        if entry.needs_native() && !native {
            return Err(Fault::MissingCapability(Capability::Extension));
        }
        if matches!(entry, Entry::Resume | Entry::BindingResume) {
            budget.charge(host, Resource::Fuel, 1)?;
        } else {
            budget.check(host)?;
        }
        let origin = OutputOrigin {
            first_slot: heap.slot_count()?,
            walking_keys: AtomicBool::new(false),
        };
        // Only an admitted dispatch may choose the first root table.
        if let Some(roots) = self.roots {
            heap.bind_roots(budget, roots.binding()?)?;
        }
        Ok((native, origin))
    }
}

/// Dispatch to the originating host and the service granted to this callee.
/// A scoped call forwarded to an extension cannot authorize another dispatch.
pub struct HostDispatch<'a, H: ExtensionHost>(HostCall<'a, H>);

impl<'a, H: ExtensionHost> HostDispatch<'a, H> {
    pub const fn into_parts(self) -> (&'a H, ExtensionId, HostCall<'a, H>) {
        (self.0.shared.host(), self.0.service, self.0)
    }
}

/// A callback operand held until the service drops it or transfers a claim.
/// Keep the dispatch's cancellation check attached until the key escapes.
#[must_use]
pub struct RetainedInput<'a> {
    value: OwnedValue<'a>,
    publication: Publication<'a>,
}

impl RetainedInput<'_> {
    pub fn get(&self) -> Result<Value, Fault<Infallible>> {
        self.value.get()
    }

    pub fn persist(self) -> Result<RootKey, Fault<Infallible>> {
        self.publication.input(self.value)
    }
}

/// Intrinsic promise and its resolving functions from the same invocation.
/// Dropping these handles does not settle the promise.
#[must_use]
pub struct PendingPromise<'a> {
    publication: Publication<'a>,
    invocation: Invocation<'a>,
    pending: &'a mut Option<Pending>,
    promise: ObjectId,
    resolve: OwnedValue<'a>,
    reject: OwnedValue<'a>,
}

impl<'a> PendingPromise<'a> {
    /// Release both handles without settling the promise.
    pub fn abandon(self) -> Forwarded<'a> {
        Forwarded(Projection::ReturnIntrinsic(self.promise, self.invocation))
    }

    /// Transfer both functions to the issuing realm and return this promise.
    /// Claim both handles there and drop them when done, even on cancellation.
    pub fn persist(self) -> Result<(Forwarded<'a>, PromiseKeys), Fault<Infallible>> {
        let (resolve, reject) = self.publication.pair(self.resolve, self.reject)?;
        // Once both keys escape, a substitute success cannot return a
        // different object. Errors and cancellation still propagate.
        *self.pending = Some(Pending::Return(Committed::Promise(self.promise)));
        let reply = Forwarded(Projection::ReturnIntrinsic(self.promise, self.invocation));
        Ok((reply, PromiseKeys { resolve, reject }))
    }
}

/// Saved functions share settlement state. Revoking the service prevents
/// new requests but does not revoke these functions. External work is not
/// saved. Claim or discard both saved IDs explicitly after restore.
#[must_use]
pub struct PromiseKeys {
    resolve: RootKey,
    reject: RootKey,
}

impl PromiseKeys {
    pub const fn resolve(&self) -> RootKey {
        self.resolve
    }

    pub const fn reject(&self) -> RootKey {
        self.reject
    }
}

/// Authority to reopen or detach one fixed private buffer. This key is
/// issued only after a successful transfer and cannot survive realm restore.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MirrorKey {
    owner: ExtensionOwner,
    service: ExtensionId,
    view: MirrorId,
}

/// The admitted mirror keeps its originating dispatch until publication.
pub type DispatchMirror<'a> = BoundMirror<'a, MirrorPayer<'a>>;

pub struct MirrorPayer<'a>(Publication<'a>);

impl climb_mirror::MirrorPayer for MirrorPayer<'_> {
    fn stopped(&mut self) -> bool {
        self.0.poll().is_err()
    }
}

/// A plain service can switch backing slices. Both directions always copy
/// all visible bytes. Dropping the loan cannot issue a new detach key.
pub struct ServiceMirror<'a> {
    loan: jillclimb_buffers::Mirror<'a>,
    publication: Publication<'a>,
    key: MirrorKey,
}

impl ServiceMirror<'_> {
    pub fn read(self, target: &mut [u8]) -> Result<MirrorKey, Fault<Infallible>> {
        self.transfer(MirrorTransfer::Read(target))
    }

    pub fn write(self, source: &[u8]) -> Result<MirrorKey, Fault<Infallible>> {
        self.transfer(MirrorTransfer::Write(source))
    }

    fn transfer(mut self, direction: MirrorTransfer<'_>) -> Result<MirrorKey, Fault<Infallible>> {
        // The host may have suspended or cancelled since it acquired the loan.
        self.publication.poll()?;
        match direction {
            MirrorTransfer::Read(target) => self.loan.copy_to(target),
            MirrorTransfer::Write(source) => self.loan.write(source),
        }
        .map_err(|_| Fault::Capacity)?;
        Ok(self.key)
    }
}

enum MirrorTransfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

/// Scoped access during a host call. Retained handles are valid only
/// in the originating realm. The host must bound its own external work.
///
/// This callback finds the first own key of `this.items` without running getters.
///
/// ```
/// # use core::ops::ControlFlow;
/// # use jillclimb_extension::{ExtensionHost, HostCall, HostInput, OwnValue, PropertyKeyHandle};
/// # use jillclimb_host_value::ValueHandle;
/// # use jillclimb_policy::Fault;
/// # async fn first<H: ExtensionHost>(call: &mut HostCall<'_, H>)
/// #     -> Result<Option<PropertyKeyHandle>, Fault<H::Error>> {
/// if let Some(root) = call.handle(HostInput::Receiver)?.object()
///     && let OwnValue::Data(ValueHandle::Object(items)) =
///         call.get_own_property(root, &b"items".map(u16::from)).await?
/// {
///     return Ok(call.own_keys(items, ControlFlow::Break).await?.break_value());
/// }
/// Ok(None)
/// # }
/// ```
///
/// Slot handles preserve aliases and cycles until collection. To keep a
/// property value or key across collection, pass its value handle to
/// [`Self::persist`] as [`HostInput::Handle`]. On a later call, use
/// [`Self::resolve_handle`] to get a fresh handle.
pub struct HostCall<'a, H: ExtensionHost> {
    callee: ObjectId,
    epoch: Epoch,
    service: ExtensionId,
    integers: &'a mut BigInts<H>,
    shared: SharedCall<'a, H>,
    receiver: &'a Value,
    pending: &'a mut Option<Pending>,
    roots: Option<&'a dyn Retain<H::Error>>,
    budget: &'a mut Budget,
    failure: &'a mut Option<Fault<H::Error>>,
    origin: &'a OutputOrigin,
    binding: Option<ObjectId>,
    method: Option<u32>,
    context: Option<ObjectId>,
    new_target: Option<ObjectId>,
    resumed: Option<(HostResume, Result<Value, Value>)>,
    suspension: Option<climb_identity::Identity>,
    collections: &'a mut Collections<H>,
    entry: Entry,
    native: Option<NativeEntry>,
}

impl<'a, H: ExtensionHost> HostCall<'a, H> {
    /// Enter the low-level API only for a binding explicitly trusted at dispatch.
    pub fn native(self) -> Option<NativeCall<'a, H>> {
        let entry = self.native?;
        let grant = self.grant();
        let SharedCall {
            invocation,
            host,
            heap,
            buffers,
            args,
        } = self.shared;
        Some(NativeCall {
            invocation,
            grant,
            entry,
            host,
            heap,
            buffers,
            args,
            budget: self.budget,
            failure: self.failure,
            origin: self.origin,
            binding: self.binding,
            method: self.method,
            context: self.context,
            new_target: self.new_target,
            resumed: self.resumed,
            suspension: self.suspension,
            integers: self.integers,
            collections: self.collections,
            pending: self.pending,
            roots: self.roots,
            receiver: *self.receiver,
        })
    }
    /// Identity of the original host function, shared by all its methods.
    /// Keep private grants out of guest-visible results. HTMLDDA is not a binding.
    pub const fn binding(&self) -> Option<ObjectId> {
        self.binding
    }

    /// Method and context are immutable slots of the callee. A forged
    /// receiver or property cannot select either one.
    pub const fn method_id(&self) -> Option<u32> {
        self.method
    }

    pub const fn context(&self) -> Option<ObjectId> {
        self.context
    }

    pub const fn new_target(&self) -> Option<ObjectId> {
        self.new_target
    }

    /// A guest return or throw. The receiver and arguments still belong to
    /// the original call. Terminal faults bypass the continuation.
    pub const fn resumed(&self) -> Option<(HostResume, Result<Value, Value>)> {
        self.resumed
    }
    /// The active heap's identity, if this host opted into stateful services.
    pub const fn owner(&self) -> Option<ExtensionOwner> {
        self.shared.heap().extension_owner()
    }

    /// Identity and live service grant of the called host function.
    pub const fn grant(&self) -> (ObjectHandle, ExtensionId) {
        (
            jillclimb_host_value::object(self.epoch, self.callee),
            self.service,
        )
    }

    pub const fn receiver(&self) -> Value {
        *self.receiver
    }

    pub const fn arguments(&self) -> &[Value] {
        self.shared.arguments()
    }

    /// Iterate over the arguments with their original issuer.
    pub fn values(&self) -> impl ExactSizeIterator<Item = ValueHandle> + '_ {
        self.arguments()
            .iter()
            .map(|&value| issue(self.epoch, value))
    }

    /// Return a temporary handle. Compaction invalidates slot handles.
    /// Use `persist` to keep a movable value across calls.
    pub fn handle(&self, input: HostInput) -> Result<ValueHandle, Fault<H::Error>> {
        Ok(issue(self.epoch, self.input(input)?))
    }

    /// Retain a selected value. Persist it to hold it past this
    /// call, then claim it on the issuing realm or [release](Self::release)
    /// it from a subsequent callback.
    pub fn retain(&mut self, input: HostInput) -> Result<RetainedInput<'_>, Fault<H::Error>> {
        let host = self.shared.host();
        let input = self.input(input)?;
        let roots = self.roots.ok_or(Fault::InvalidState)?;
        Ok(RetainedInput {
            value: Self::acquire(host, self.budget, roots, input)?,
            publication: Publication::new(host, self.budget),
        })
    }

    // Storage may poll a different host. Check the dispatch on both
    // sides of the loan, even if storage returns an error.
    fn acquire(
        host: &H,
        budget: &mut Budget,
        roots: &'a dyn Retain<H::Error>,
        value: Value,
    ) -> Result<OwnedValue<'a>, Fault<H::Error>> {
        budget.check(host)?;
        let result = roots.own(budget, value);
        budget.check(host)?;
        result
    }

    /// Create a pending promise as the reply. When idle, call either
    /// function with `Realm::call_owned`. The first call wins. Resolution
    /// may invoke a guest then getter immediately. Drive jobs separately
    /// with `Realm::run_next_job`.
    pub async fn pending_promise(self) -> Result<PendingPromise<'a>, OutputError> {
        if self.failure.is_some() {
            return Err(OutputError);
        }
        // Only an ordinary binding may forward a promise. Refuse before
        // allocating it or allowing its resolving functions to escape.
        if self.entry.needs_native() {
            *self.failure = Some(Fault::InvalidState);
            return Err(OutputError);
        }
        let result = pin!(async {
            let SharedCall { host, heap, .. } = self.shared;
            self.budget.charge_fuel(host, 1).await?;
            let roots = self.roots.ok_or(Fault::InvalidState)?;
            let cap = pin!(jillclimb_promise_objects::Capability::intrinsic(
                host,
                self.budget,
                heap,
            ))
            .await?;
            cap.check_intrinsic(heap)?;
            let resolve = Self::acquire(
                host,
                self.budget,
                roots,
                Value::Object(cap.callbacks.resolve),
            )?;
            let reject = Self::acquire(
                host,
                self.budget,
                roots,
                Value::Object(cap.callbacks.reject),
            )?;
            cap.check_intrinsic(heap)?;
            self.budget.check(host)?;
            Ok(PendingPromise {
                publication: Publication::new(host, self.budget),
                invocation: self.shared.invocation,
                pending: self.pending,
                promise: cap.promise,
                resolve,
                reject,
            })
        })
        .await;
        result.map_err(|error| {
            *self.failure = Some(error);
            OutputError
        })
    }

    /// Transfer an owned input to the realm without forgetting its issuer.
    pub fn persist(&mut self, input: HostInput) -> Result<RootKey, Fault<H::Error>> {
        self.retain(input)?.persist().map_err(Fault::widen)
    }

    /// Release one persisted reference issued by this realm. A foreign key
    /// or one with no local transfer left yields `Fault::InvalidState`.
    /// Owned references and saved claims from a checkpoint stay live.
    pub fn release(&self, key: RootKey) -> Result<(), Fault<H::Error>> {
        self.roots.ok_or(Fault::InvalidState)?.release(key)
    }

    /// Resolve a root in its issuing realm without re-entering the VM.
    pub fn resolve(&self, key: RootKey) -> Result<Value, Fault<H::Error>> {
        self.roots.ok_or(Fault::InvalidState)?.resolve(key)
    }

    /// Borrow a persisted value in the current epoch without consuming its root.
    pub fn resolve_handle(&mut self, key: RootKey) -> Result<ValueHandle, Fault<H::Error>> {
        let value = resolve_root(self.shared.host, self.budget, self.roots, key)?;
        Ok(issue(self.epoch, value))
    }

    /// Select a live root on this call, and resolve it again during publication.
    pub fn return_root(self, key: RootKey) -> Result<HostResult<'a, H>, Fault<H::Error>> {
        self.resolve(key)?;
        Ok(HostResult::Forward(Forwarded(Projection::ReturnRoot(key))))
    }

    fn input(&self, from: HostInput) -> Result<Value, Fault<H::Error>> {
        match from {
            HostInput::Handle(handle) => {
                let value = resolve(self.epoch, handle).ok_or(Fault::InvalidState)?;
                check_value(self.shared.heap(), self.integers, value)?;
                Ok(value)
            }
            HostInput::Argument(i) => self.arguments().get(i).copied().ok_or(Fault::InvalidState),
            HostInput::Receiver => Ok(self.receiver()),
            HostInput::Callee => Ok(Value::Object(self.callee)),
            HostInput::Immediate(value) => Ok(value.into()),
            HostInput::ResumeState => Ok(self.resumed.ok_or(Fault::InvalidState)?.0.state),
            HostInput::Completion => {
                let (Ok(value) | Err(value)) = self.resumed.ok_or(Fault::InvalidState)?.1;
                Ok(value)
            }
        }
    }

    /// Return this reply to invoke a built-in on the active stack. Select both operands
    /// before releasing the request. Commit host effects only after success.
    /// Native methods and parked native calls use [`NativeResult::CallBuiltin`].
    pub fn call_builtin(
        self,
        builtin: HostBuiltin,
        input: HostInput,
        step: u32,
        state: HostInput,
    ) -> Result<HostResult<'a, H>, Fault<H::Error>> {
        if self.entry.needs_native() {
            return Err(Fault::InvalidState);
        }
        let value = self.input(input)?;
        let state = self.input(state)?;
        *self.pending = Some(Pending::Builtin(builtin, value, HostResume { step, state }));
        Ok(HostResult::Forward(Forwarded(Projection::Builtin)))
    }

    /// Forward the guest result unchanged, including the identity of a throw.
    pub fn forward_completion(self) -> Option<HostResult<'a, H>> {
        Some(HostResult::Forward(Forwarded(Projection::Completion(
            self.resumed?.1,
        ))))
    }

    /// Choose the reply here, while the host can still handle a missing argument.
    pub fn return_argument(self, index: usize) -> Option<HostResult<'a, H>> {
        let value = self.shared.arguments().get(index)?;
        Some(HostResult::Forward(Forwarded(Projection::Return(value))))
    }

    pub fn throw_argument(self, index: usize) -> Option<HostResult<'a, H>> {
        let value = self.shared.arguments().get(index)?;
        Some(HostResult::Forward(Forwarded(Projection::Throw(value))))
    }

    pub const fn return_receiver(self) -> HostResult<'a, H> {
        HostResult::Forward(Forwarded(Projection::Return(self.receiver)))
    }

    pub const fn throw_receiver(self) -> HostResult<'a, H> {
        HostResult::Forward(Forwarded(Projection::Throw(self.receiver)))
    }

    /// Resolve an original intrinsic in an argument object's associated
    /// realm. Unlike `GetFunctionRealm`, this does not inspect proxy targets.
    /// Keep these handles private: intrinsics carry their realm's authority.
    pub fn associated_intrinsic(
        self,
        index: usize,
        intrinsic: RealmIntrinsic,
    ) -> Result<Option<HostResult<'a, H>>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.arguments().get(index) else {
            return Ok(None);
        };
        let heap = self.shared.heap();
        let realm = heap.realm_of(object)?;
        let id = heap.intrinsic_in(realm, intrinsic.into())?;
        Ok(Some(HostResult::Forward(Forwarded(
            Projection::ReturnIntrinsic(id, self.shared.invocation),
        ))))
    }

    /// Check the buffer or view brand without reading its storage. A
    /// resizable view can change bounds between conversion and `bytes`.
    pub fn is_buffer_source(&self, index: usize) -> Result<bool, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.shared.arguments().get(index) else {
            return Ok(false);
        };
        Ok(matches!(
            self.shared.heap().kind(object)?,
            ObjectKind::ArrayBuffer(_)
                | ObjectKind::TypedArray { .. }
                | ObjectKind::DataView { .. }
        ))
    }

    /// Borrow exactly the bytes of a direct, realm-local `BufferSource`.
    /// Never follow proxies, consult properties or expose external storage.
    pub fn bytes(&self, index: usize) -> Result<Option<&[u8]>, Fault<H::Error>> {
        self.shared.bytes(index)
    }

    /// Keep the result of a finished host operation if the adapter
    /// substitutes another completion during cleanup. Exceptions, host
    /// failures and cancellation still propagate.
    pub const fn return_committed(self, value: Immediate) -> HostResult<'a, H> {
        *self.pending = Some(Pending::Return(Committed::Immediate(value)));
        HostResult::Return(value)
    }

    /// Commit a receipt selected from this invocation. Exceptions and
    /// host failures propagate as they do for a committed immediate.
    pub fn return_committed_argument(self, index: usize) -> Option<HostResult<'a, H>> {
        let value = self.shared.arguments().get(index)?;
        *self.pending = Some(Pending::Return(Committed::Argument(*value)));
        Some(HostResult::Forward(Forwarded(Projection::Return(value))))
    }

    /// Start a fixed shared group or extend it from the latest alias.
    pub const fn alias_local_shared(
        self,
        previous: Option<usize>,
        next: usize,
    ) -> HostResult<'a, H> {
        let previous = match previous {
            None => None,
            Some(i) => Some(SharedPrefix::Local(i)),
        };
        HostResult::AliasLocalShared(self.shared.alias(self.budget, previous, next, false))
    }

    /// Core returns the selected buffer object only after binding its prefix.
    pub const fn alias_mirror(
        self,
        previous: Option<usize>,
        next: usize,
        memory: MemoryId,
    ) -> HostResult<'a, H> {
        *self.pending = Some(Pending::Alias);
        let previous = match previous {
            None => None,
            Some(i) => Some(SharedPrefix::Mirror(i, memory)),
        };
        HostResult::AliasLocalShared(self.shared.alias(self.budget, previous, next, true))
    }

    /// Ask core to follow the function argument to its original realm.
    /// Restrict this operation to private, trusted bindings.
    pub fn function_intrinsic(
        self,
        index: usize,
        intrinsic: RealmIntrinsic,
    ) -> Option<HostResult<'a, H>> {
        self.shared
            .intrinsic(index, intrinsic.into())
            .map(HostResult::FunctionIntrinsic)
    }

    /// Evaluate the first argument as a script if it is a string.
    /// Compilation still requires a live string-compilation grant.
    pub const fn evaluate_script(self) -> HostResult<'a, H> {
        match self.shared.evaluate() {
            Some(request) => HostResult::EvaluateScript(request),
            None => HostResult::Error(ErrorKind::Type),
        }
    }

    /// Detach the first argument using the optional second argument as key.
    /// A missing key and a present `undefined` remain distinct.
    pub const fn detach_array_buffer(self) -> HostResult<'a, H> {
        HostResult::DetachArrayBuffer(self.shared.detach_argument())
    }

    /// Ask core to detach this service's mirror after host cleanup succeeds.
    /// Only the active call retains the argument index.
    pub fn detach_mirror(self, index: usize, key: MirrorKey) -> HostResult<'a, H> {
        let authorized = self.owner() == Some(key.owner) && self.service == key.service;
        HostResult::DetachMirror(MirrorRetirement(
            Retirement::Local(self.shared, index, authorized.then_some(key.view)),
            self.budget,
        ))
    }

    pub fn detach_bound<'view>(
        self,
        index: usize,
        obsolete: jillclimb_buffers::ObsoleteMirror<'view>,
    ) -> Result<climb_mirror::PreparedRetirement<'view, HostResult<'a, H>>, Fault<H::Error>> {
        climb_mirror::prepare(obsolete, move |obsolete| {
            let id = self.shared.buffer_id(self.budget, index)?;
            let loan =
                self.shared
                    .buffers
                    .retirement(self.shared.host, self.budget, id, obsolete)?;
            *self.pending = Some(Pending::Retire);
            Ok(HostResult::DetachMirror(MirrorRetirement(
                Retirement::Bound(loan),
                self.budget,
            )))
        })
    }

    pub fn mirror_id(&mut self, index: usize) -> Result<MirrorId, Fault<H::Error>> {
        let id = self.shared.buffer_id(self.budget, index)?;
        mirror_view(self.shared.host, self.budget, self.shared.buffers, id)
    }

    pub fn bound_mirror(
        &mut self,
        index: usize,
        shared: bool,
        len: usize,
    ) -> Result<DispatchMirror<'_>, Fault<H::Error>> {
        let id = self.shared.buffer_id(self.budget, index)?;
        let request = MirrorRequest::view(shared, len);
        let loan =
            self.shared
                .buffers
                .extension_mirror(self.shared.host, self.budget, id, request)?;
        native_mirror(loan, Publication::new(self.shared.host, self.budget))
    }

    /// First transfer requires an ordinary fixed buffer and an identified
    /// realm. Reopening a protected buffer requires its exact service key.
    pub fn mirror(
        &mut self,
        index: usize,
        previous: Option<MirrorKey>,
        len: usize,
    ) -> Result<ServiceMirror<'_>, Fault<H::Error>> {
        let id = self.shared.buffer_id(self.budget, index)?;
        let owner = self.owner();
        let request = MirrorRequest::Private(len);
        let loan =
            self.shared
                .buffers
                .extension_mirror(self.shared.host, self.budget, id, request)?;
        let key = MirrorKey {
            owner: owner.ok_or(Fault::MissingCapability(Capability::Extension))?,
            service: self.service,
            view: loan.id(),
        };
        if previous != loan.host_only().then_some(key) {
            return Err(Fault::InvalidState);
        }
        let loan = jillclimb_buffers::unbound(loan).ok_or(Fault::InvalidState)?;
        Ok(ServiceMirror {
            loan,
            publication: Publication::new(self.shared.host, self.budget),
            key,
        })
    }

    /// Writes require an explicitly supplied, mutable, local `ArrayBuffer`.
    /// Dropping the loan before exposing bytes preserves the mirror.
    pub fn prepare_write(
        &mut self,
        index: usize,
    ) -> Result<Option<LocalWrite<'_>>, Fault<H::Error>> {
        self.shared.prepare_write(self.budget, index)
    }

    /// Inspect a direct shared buffer argument without following proxies or
    /// invoking guest properties. Dormant or revoked grants remain denied.
    pub fn shared_buffer(
        self,
        index: usize,
    ) -> Result<Option<SharedArgument<'a, H>>, Fault<H::Error>> {
        self.shared.shared_buffer(self.budget, index)
    }

    /// Read an own property of an ordinary object or array. Pass exact
    /// UTF-16 units or a live [`PropertyKeyHandle`]. Missing names are never
    /// interned. A hole is absent even if the prototype has that index.
    /// Accessors are reported without exposing or calling them.
    /// Other object kinds, including proxies, return `Fault::Unsupported`.
    /// Foreign or expired handles return `Fault::InvalidState` before charging fuel.
    pub async fn get_own_property<'k>(
        &mut self,
        object: ObjectHandle,
        key: impl Into<HostPropertyName<'k>> + Send,
    ) -> Result<OwnValue, Fault<H::Error>> {
        let key = key.into().local(self.epoch).ok_or(Fault::InvalidState)?;
        let object = self.check_object(object).await?;
        let host = self.shared.host;
        let heap = self.shared.heap();
        let descriptor = match key {
            PropertyName::Unstored(units) => heap.own_units(host, self.budget, object, units)?,
            PropertyName::Existing(key) => heap.own(host, self.budget, object, key)?,
        };
        let value = own_value(heap, self.integers, self.epoch, descriptor)?;
        self.budget.charge_fuel(host, 0).await?;
        Ok(value)
    }

    /// Visit all own keys of the same kinds as `get_own_property`, including
    /// non-enumerables. Array indices come first in numeric order, then
    /// other strings in creation order (starting with `length` on arrays),
    /// then symbols in creation order. No guest code runs.
    ///
    /// The snapshot uses the active fuel and storage quotas. Return
    /// `Break` to stop delivery early. A fault may follow completed visits.
    /// After enumeration, pass collected keys to [`Self::get_own_property`]
    /// or, for string keys, pass `HostInput::Handle(key.value())` to [`Self::string`].
    pub async fn own_keys<B>(
        &mut self,
        object: ObjectHandle,
        mut visit: impl FnMut(PropertyKeyHandle) -> ControlFlow<B> + Send,
    ) -> Result<ControlFlow<B>, Fault<H::Error>> {
        let _walk = self.origin.begin_key_walk()?;
        let object = self.check_object(object).await?;
        let host = self.shared.host;
        let heap = &mut *self.shared.heap;
        let keys = pin!(snapshot_keys(host, self.budget, heap, object, &[])).await?;
        let result = {
            let mut snapshot = KeySnapshot {
                keys,
                budget: self.budget,
                heap,
            };
            let KeySnapshot { keys, budget, heap } = &mut snapshot;
            loop {
                let Some(key) = keys.next_funded(host, budget, heap).await? else {
                    break ControlFlow::Continue(());
                };
                heap.check_value(key.value())?;
                budget.check(host)?;
                if let ControlFlow::Break(reason) = visit(property_key(self.epoch, key)) {
                    break ControlFlow::Break(reason);
                }
            }
        };
        drop(visit);
        self.budget.check(host)?;
        Ok(result)
    }

    async fn check_object(&mut self, object: ObjectHandle) -> Result<ObjectId, Fault<H::Error>> {
        let id = local(self.epoch, object).ok_or(Fault::InvalidState)?;
        self.budget.charge_fuel(self.shared.host, 1).await?;
        let kind = self.shared.heap.kind(id)?;
        self.budget.check(self.shared.host)?;
        if !matches!(kind, ObjectKind::Ordinary | ObjectKind::Array { .. }) {
            return Err(Fault::Unsupported);
        }
        Ok(id)
    }

    /// Read exact UTF-16 units, including any unpaired surrogate.
    pub fn string(&self, from: HostInput) -> Result<&[u16], Fault<H::Error>> {
        let Value::String(id) = self.input(from)? else {
            return Err(Fault::InvalidState);
        };
        self.shared.heap().string(id)
    }

    /// Borrow the sign and little-endian magnitude of an integer. Zero
    /// has an empty magnitude. The view cannot outlive this host call.
    pub fn bigint(&self, from: HostInput) -> Result<BigInt<'_>, Fault<H::Error>> {
        let Value::BigInt(id) = self.input(from)? else {
            return Err(Fault::InvalidState);
        };
        self.integers.get(id)
    }
}

// A service may drop the enumeration future during a fuel wait and
// continue using the call. Always restore the enclosing key frame.
struct KeySnapshot<'a, H: HeapHost> {
    keys: Keys,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Drop for KeySnapshot<'_, H> {
    fn drop(&mut self) {
        if self.keys.release(self.budget, self.heap).is_err() {
            self.budget.invalidate();
        }
    }
}

/// An exact UTF-16 spelling or an issued string or symbol.
#[derive(Clone, Copy, Debug)]
pub enum HostPropertyName<'a> {
    Units(&'a [u16]),
    Key(PropertyKeyHandle),
}

impl<'a> HostPropertyName<'a> {
    fn local(self, epoch: Epoch) -> Option<PropertyName<'a>> {
        match self {
            Self::Units(units) => Some(PropertyName::Unstored(units)),
            Self::Key(key) => Some(PropertyName::Existing(local(epoch, key)?)),
        }
    }
}

impl<'a> From<&'a [u16]> for HostPropertyName<'a> {
    fn from(units: &'a [u16]) -> Self {
        Self::Units(units)
    }
}

impl<'a, const N: usize> From<&'a [u16; N]> for HostPropertyName<'a> {
    fn from(units: &'a [u16; N]) -> Self {
        Self::Units(units)
    }
}

impl From<PropertyKeyHandle> for HostPropertyName<'_> {
    fn from(key: PropertyKeyHandle) -> Self {
        Self::Key(key)
    }
}

/// Built-ins selected in the host function's realm without guest lookup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostBuiltin {
    /// Serialize a value, including guest getters and toJSON.
    JsonStringify,
    /// Parse a value, including guest string coercion.
    JsonParse,
}

/// A value selected on this call without a raw heap index.
#[derive(Clone, Copy, PartialEq)]
pub enum HostInput {
    /// Collection expires slot handles, even if it reuses the same slot.
    Handle(ValueHandle),
    Immediate(Immediate),
    /// Value returned or thrown by the resumed guest operation.
    Completion,
    /// State passed when invoking that operation.
    ResumeState,
    Callee,
    Argument(usize),
    Receiver,
}

/// A fresh, frozen shared buffer. Only its creating invocation may
/// link the buffer to an earlier memory view and expose its slot.
#[must_use]
pub struct PendingMirror<'a>(ObjectId, Invocation<'a>);

/// Only the call may select an operand. A reply holds its input, not a
/// position to resolve after the host has finished.
pub struct Forwarded<'a>(Projection<'a>);

// The invocation lifetime is invariant. A nested host can borrow a stored
// call or reply for less time, but must not shorten its authority to that
// of the new request.
type Invocation<'a> = core::marker::PhantomData<fn(&'a ()) -> &'a ()>;

enum Projection<'a> {
    Builtin,
    Completion(Result<Value, Value>),
    Native { returned: bool },
    ReturnRoot(RootKey),
    Return(&'a Value),
    Throw(&'a Value),
    ReturnIntrinsic(ObjectId, Invocation<'a>),
}

struct OutputOrigin {
    first_slot: u32,
    walking_keys: AtomicBool,
}

impl OutputOrigin {
    fn begin_key_walk<E>(&self) -> Result<KeyWalk<'_>, Fault<E>> {
        if self.walking_keys.swap(true, Relaxed) {
            return Err(Fault::InvalidState);
        }
        Ok(KeyWalk(&self.walking_keys))
    }
}

// A forgotten future skips cleanup even while building the snapshot.
// Dispatch must reject its reply before resuming an enclosing guest walk.
struct KeyWalk<'a>(&'a AtomicBool);

impl Drop for KeyWalk<'_> {
    fn drop(&mut self) {
        self.0.store(false, Relaxed);
    }
}

/// A fresh array under construction. Each invocation lends its own
/// nonzero-sized stack slot, even if two heaps have the same slot count.
pub struct OutputArray<'a> {
    origin: &'a OutputOrigin,
    object: ObjectId,
}

impl OutputArray<'_> {
    /// Stop appending and expose the completed array in its issuing call.
    pub fn finish<H>(self, call: &mut NativeCall<'_, H>) -> Result<ObjectId, OutputError>
    where
        H: ExtensionHost,
    {
        call.output(self.resolve(call.origin))
    }

    fn resolve<E>(&self, origin: &OutputOrigin) -> Result<ObjectId, Fault<E>> {
        if !core::ptr::eq(self.origin, origin) {
            return Err(Fault::InvalidState);
        }
        Ok(self.object)
    }
}

/// Low-level operations of an explicitly trusted native service. A raw
/// slot can collide with a peer or be reassigned by collection. Only the
/// issuing invocation may use it. Prefer `HostCall` for direct operands.
pub struct NativeCall<'a, H: ExtensionHost> {
    invocation: Invocation<'a>,
    entry: NativeEntry,
    heap: &'a mut Heap<H>,
    budget: &'a mut Budget,
    failure: &'a mut Option<Fault<H::Error>>,
    origin: &'a OutputOrigin,
    binding: Option<ObjectId>,
    method: Option<u32>,
    context: Option<ObjectId>,
    new_target: Option<ObjectId>,
    resumed: Option<(HostResume, Result<Value, Value>)>,
    suspension: Option<climb_identity::Identity>,
    integers: &'a mut BigInts<H>,
    host: &'a H,
    buffers: &'a mut Buffers<H>,
    collections: &'a mut Collections<H>,
    pending: &'a mut Option<Pending>,
    roots: Option<&'a dyn Retain<H::Error>>,
    receiver: Value,
    args: &'a [Value],

    grant: (ObjectHandle, ExtensionId),
}

/// One grant from a fresh initializer with a permanent native method.
/// The loan keeps the originating invocation and service together.
pub struct NativeInstallation<'g, 'a, H: ExtensionHost>(&'g mut NativeCall<'a, H>);

impl<'g, H: ExtensionHost> NativeInstallation<'g, '_, H> {
    /// Prepare the same service and callee that own the native method.
    pub fn prepare(
        self,
    ) -> Result<(ExtensionOwner, ExtensionId, PendingService<'g>), Fault<H::Error>> {
        let owner = self.0.owner().ok_or(Fault::InvalidState)?;
        let (_, service) = self.0.grant();
        let pending = self.0.prepare_callee()?;
        Ok((owner, service, pending))
    }
}

impl<'a, H: ExtensionHost> NativeCall<'a, H> {
    /// Take the private grant after setup. Refusal needs a fresh installation.
    pub const fn installation(&mut self) -> Option<NativeInstallation<'_, 'a, H>> {
        if !matches!(self.entry, NativeEntry::Anchored) {
            return None;
        }
        self.entry = NativeEntry::Issued;
        Some(NativeInstallation(self))
    }

    /// A guest callback can require more guest steps before returning to
    /// the suspended interpreter. Carry its identity outside the JS heap.
    pub const fn suspension(&self) -> Option<climb_identity::Identity> {
        self.suspension
    }

    pub const fn suspend(&mut self, id: climb_identity::Identity) {
        self.suspension = Some(id);
    }

    /// Private initialization cannot be requested through a guest-visible
    /// function, even one granted the same service.
    pub const fn is_initializer(&self) -> bool {
        !matches!(self.entry, NativeEntry::Call)
    }

    pub const fn owner(&self) -> Option<ExtensionOwner> {
        self.heap.extension_owner()
    }

    pub const fn grant(&self) -> (ObjectHandle, ExtensionId) {
        self.grant
    }

    /// Keep the grant reversible until the peer accepts the completed loan.
    pub fn prepare_callee(&mut self) -> Result<PendingService<'_>, Fault<H::Error>> {
        let callee = self.binding.ok_or(Fault::InvalidState)?;
        let roots = self.roots.ok_or(Fault::InvalidState)?;
        let value = HostCall::acquire(self.host, self.budget, roots, Value::Object(callee))?;
        let pending = jillclimb_host_roots::prepare_service(value, callee);
        // The reservation's final unlock can stop the dispatch. Retain the
        // rollback obligation until the caller can accept the native grant.
        self.budget.check(self.host)?;
        pending.map_err(Fault::widen)
    }

    /// Record the native action on the originating invocation before the
    /// adapter runs any cleanup. It cannot redirect a committed callback.
    pub const fn finish(self, result: NativeResult) -> HostResult<'a, H> {
        *self.pending = Some(Pending::Native(result, self.suspension));
        HostResult::Forward(Forwarded(Projection::Native {
            returned: matches!(result, NativeResult::Return(_)),
        }))
    }
    /// Resolve a host-held identity without re-entering the running realm.
    pub fn resolve(&self, id: RootKey) -> Result<Value, Fault<H::Error>> {
        self.roots.ok_or(Fault::InvalidState)?.resolve(id)
    }

    pub const fn receiver(&self) -> Value {
        self.receiver
    }

    pub const fn arguments(&self) -> &[Value] {
        self.args
    }

    /// Identity of the original host function, shared by all its methods.
    /// Keep private grants out of guest-visible results. HTMLDDA is not a binding.
    pub const fn binding(&self) -> Option<ObjectId> {
        self.binding
    }

    /// Method and context are immutable slots of the callee. A forged
    /// receiver or property cannot select either one.
    pub const fn method_id(&self) -> Option<u32> {
        self.method
    }

    pub const fn context(&self) -> Option<ObjectId> {
        self.context
    }

    pub const fn new_target(&self) -> Option<ObjectId> {
        self.new_target
    }

    /// A guest return or throw. The receiver and arguments still belong to
    /// the original call. Terminal faults bypass the continuation.
    pub const fn resumed(&self) -> Option<(HostResume, Result<Value, Value>)> {
        self.resumed
    }

    /// Store a context-free method on the private initializer. A permanent
    /// service root can then prove its native origin even after collection
    /// removes every method reachable from the public namespace.
    pub async fn initializer_method(&mut self, method: u32) -> Result<ObjectId, OutputError> {
        let grant = self.grant.0.id();
        if !matches!(self.entry, NativeEntry::Install) || self.binding != Some(grant) {
            return self.output(Err(Fault::InvalidState));
        }
        let function = self.method("", 0, grant, method, false).await?;
        let key = self.key("".into()).await?;
        let descriptor = Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Object(function),
                writable: false,
            },
        };
        self.define(grant, key, descriptor).await?;
        self.entry = NativeEntry::Anchored;
        Ok(function)
    }

    /// Create a function that shares this function's live grant. Revoking
    /// or rebinding the original also affects all methods created from it.
    /// A constructor must return an object and choose its prototype.
    pub async fn method(
        &mut self,
        name: &str,
        arity: u32,
        context: ObjectId,
        method: u32,
        constructor: bool,
    ) -> Result<ObjectId, OutputError> {
        let realm = self.global()?;
        self.method_in(realm, name, arity, context, method, constructor)
            .await
    }

    /// Use the associated realm and original function prototype of `realm`.
    /// The method still delegates to this call's binding.
    pub async fn method_in(
        &mut self,
        realm: ObjectId,
        name: &str,
        arity: u32,
        context: ObjectId,
        method: u32,
        constructor: bool,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let realm = self.heap.realm_of(realm)?;
            let binding = self.binding.ok_or(Fault::InvalidState)?;
            self.heap.kind(context)?;
            let kind = ObjectKind::host_method(binding, context, method, constructor);
            let units = name
                .len()
                .checked_add(FUNCTION_KEYS)
                .ok_or(Fault::Overflow)?;
            pin!(
                self.heap
                    .reserve(self.host, self.budget, FUNCTION_SLOTS, units)
            )
            .await?;
            pin!(self.budget.admit_fuel(self.host, units))
                .await
                .map_err(jillclimb_policy::Stop::fault)?;
            let mut batch = self.heap.batch();
            let name = batch.intern_str(self.host, self.budget, name)?;
            let previous = batch.realm();
            batch.enter_realm(realm)?;
            let id = create_function(self.host, self.budget, &mut batch, kind, name, arity)?;
            batch.enter_realm(previous)?;
            self.budget.check(self.host)?;
            batch.commit();
            Ok(id)
        })
        .await;
        self.output(result)
    }

    /// Allocate a `Map` or `WeakMap` for a private method context. Keep the
    /// result out of guest-visible properties. No guest constructors run.
    pub async fn private_map(&mut self, weak: bool) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let kind = if weak {
            CollectionKind::WeakMap
        } else {
            CollectionKind::Map
        };
        let intrinsic = jillclimb_collection_constructor::prototype(kind);
        let prototype = self.output(self.heap.intrinsic(intrinsic))?;
        let result = pin!(jillclimb_collection_constructor::create(
            self.host,
            self.budget,
            self.heap,
            self.collections,
            kind,
            prototype
        ))
        .await;
        self.output(result)
    }

    /// Read a trusted map's internal entries without invoking guest code.
    pub fn map_get(&mut self, map: ObjectId, key: Value) -> Result<Value, OutputError> {
        let id = self.map_id(map, key)?;
        let result = self.collections.get(self.host, self.budget, id, key);
        Ok(self.output(result)?.unwrap_or(Value::Undefined))
    }

    /// Read a strong map's size and entry, distinguishing absence from `undefined`.
    pub fn map_entry(
        &mut self,
        map: ObjectId,
        key: Value,
    ) -> Result<(u32, Option<Value>), OutputError> {
        // A primitive key rejects weak maps, which can lose entries during GC.
        let id = self.map_id(map, Value::Null)?;
        self.output(check_value(self.heap, self.integers, key))?;
        let result = self.collections.get(self.host, self.budget, id, key);
        let entry = self.output(result)?;
        Ok((self.output(self.collections.size(id))?, entry))
    }

    /// Write a trusted map's internal entries. Weak keys must be objects.
    pub async fn map_set(
        &mut self,
        map: ObjectId,
        key: Value,
        value: Value,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        let id = self.map_id(map, key)?;
        self.output(check_value(self.heap, self.integers, value))?;
        let result = pin!(async {
            pin!(
                self.heap
                    .collection_insertion(self.collections, id, key, value)?
                    .put(self.host, self.budget)
            )
            .await
        })
        .await;
        self.output(result)
    }

    fn map_id(&mut self, map: ObjectId, key: Value) -> Result<CollectionId, OutputError> {
        self.output(check_value(self.heap, self.integers, key))?;
        let ObjectKind::Collection(id) = self.output(self.heap.kind(map))? else {
            return self.output(Err(Fault::InvalidState));
        };
        if self.output(self.collections.owner(id))? != map {
            return self.output(Err(Fault::InvalidState));
        }
        let kind = self.output(self.collections.kind(id))?;
        if kind.is_set() || (kind.is_weak() && !matches!(key, Value::Object(_))) {
            return self.output(Err(Fault::InvalidState));
        }
        Ok(id)
    }

    /// Copy UTF-8 into the guest string table without guest conversions.
    pub async fn intern_str(&mut self, text: &str) -> Result<StringId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let host = self.host;
            let budget = &mut *self.budget;
            pin!(self.heap.reserve(host, budget, 1, text.len())).await?;
            pin!(budget.admit_fuel(host, text.len()))
                .await
                .map_err(jillclimb_policy::Stop::fault)?;
            self.heap.intern_str(host, budget, text)
        })
        .await;
        self.output(result)
    }

    /// Intern the complete source, preserving unpaired surrogates.
    /// The inner error belongs to the producer. Output faults remain sticky.
    pub async fn utf16<E>(
        &mut self,
        units: impl ExactSizeIterator<Item = Result<u16, E>> + Send,
    ) -> Result<Result<StringId, E>, OutputError>
    where
        E: Send,
    {
        self.begin_output().await?;
        let len = self.output(jillclimb_heap::declared_units(&units))?;
        let mut refused = None;
        let result = pin!(async {
            pin!(self.heap.reserve(self.host, self.budget, 1, len)).await?;
            pin!(self.heap.generate_string_funded(
                self.host,
                self.budget,
                len,
                Units(units, &mut refused)
            ))
            .await
        })
        .await;
        match refused {
            Some(error) => Ok(Err(error)),
            None => self.output(result).map(Ok),
        }
    }

    /// Convert signed two's complement or unsigned bits to a guest `BigInt`.
    pub async fn bigint64(&mut self, bits: u64, signed: bool) -> Result<Value, OutputError> {
        self.begin_output().await?;
        let result = self
            .integers
            .intern64(self.host, self.budget, bits, signed)
            .await;
        self.output(result).map(Value::BigInt)
    }

    /// Create an ordinary object with enumerable own data properties.
    /// Inherited setters, including `__proto__`, cannot intercept a write.
    pub async fn record(&mut self, fields: &[(&str, Value)]) -> Result<ObjectId, OutputError> {
        self.build_record(fields, Some(Intrinsic::ObjectPrototype))
            .await
    }

    /// A null-prototype record. Keep it private if it contains trusted state.
    pub async fn state(&mut self, fields: &[(&str, Value)]) -> Result<ObjectId, OutputError> {
        self.build_record(fields, None).await
    }

    async fn build_record(
        &mut self,
        fields: &[(&str, Value)],
        proto: Option<Intrinsic>,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let host = self.host;
            let budget = &mut *self.budget;
            let proto = proto.map(|id| self.heap.intrinsic(id)).transpose()?;
            let slots = fields
                .len()
                .checked_mul(2)
                .and_then(|n| n.checked_add(1))
                .ok_or(Fault::Overflow)?;
            let mut units = 0usize;
            for &(key, value) in fields {
                budget.charge_fuel(host, 1).await?;
                check_value(self.heap, self.integers, value)?;
                units = units.checked_add(key.len()).ok_or(Fault::Overflow)?;
            }
            pin!(self.heap.reserve(host, budget, slots, units)).await?;
            let mut batch = self.heap.batch();
            let id = batch.create_object(host, budget, ObjectKind::Ordinary, proto)?;
            for &(key, value) in fields {
                pin!(budget.admit_fuel(host, key.len()))
                    .await
                    .map_err(jillclimb_policy::Stop::fault)?;
                let key = PropertyKey::String(batch.intern_str(host, budget, key)?);
                if !batch.define(host, budget, id, key, Descriptor::data(value).into())? {
                    return Err(Fault::InvalidState);
                }
            }
            budget.check(host)?;
            batch.commit();
            Ok(id)
        })
        .await;
        self.output(result)
    }

    /// Create an empty array with the original Array prototype.
    pub async fn array(&mut self) -> Result<OutputArray<'a>, OutputError> {
        let realm = self.global()?;
        self.array_in(realm).await
    }

    /// Use both the realm and array prototype associated with this object.
    pub async fn array_in(&mut self, realm: ObjectId) -> Result<OutputArray<'a>, OutputError> {
        self.begin_output().await?;
        let realm = self.output(self.heap.realm_of(realm))?;
        let proto = self.output(self.heap.intrinsic_in(realm, Intrinsic::ArrayPrototype))?;
        let kind = ObjectKind::Array {
            length: 0,
            writable: true,
        };
        let object = self.create_in(realm, kind, Some(proto)).await?;
        Ok(OutputArray {
            origin: self.origin,
            object,
        })
    }

    /// Append an own data property to an array created by this call.
    /// Older arrays and proxies cannot serve as output storage.
    pub async fn push(&mut self, array: &OutputArray<'_>, value: Value) -> Result<(), OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let array = array.resolve(self.origin)?;
            check_value(self.heap, self.integers, value)?;
            pin!(jillclimb_iterable_entries::append(
                self.host,
                self.budget,
                self.heap,
                Value::Object(array),
                value
            ))
            .await
        })
        .await;
        self.output(result)
    }

    /// Test an ordinary object or array for an own numeric property.
    /// No proxy trap, inherited getter or own accessor runs.
    pub async fn owns_index(&mut self, object: ObjectId, index: u32) -> Result<bool, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            if !matches!(
                self.heap.kind(object)?,
                ObjectKind::Ordinary | ObjectKind::Array { .. }
            ) {
                return Err(Fault::InvalidState);
            }
            let Some(key) = self.heap.find_index(self.host, self.budget, index)? else {
                return Ok(false);
            };
            Ok(self
                .heap
                .own(self.host, self.budget, object, PropertyKey::String(key))?
                .is_some())
        })
        .await;
        self.output(result)
    }

    /// Create an ordinary fixed-length `ArrayBuffer` containing a copy.
    pub async fn array_buffer(&mut self, bytes: &[u8]) -> Result<ObjectId, OutputError> {
        self.make_buffer(bytes.len(), false, Some(bytes)).await
    }

    /// Create fixed-length, zeroed storage under the live memory budget.
    pub async fn buffer(&mut self, length: usize, shared: bool) -> Result<ObjectId, OutputError> {
        self.make_buffer(length, shared, None).await
    }

    async fn make_buffer(
        &mut self,
        length: usize,
        shared: bool,
        bytes: Option<&[u8]>,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let host = self.host;
            let proto = self.heap.intrinsic(if shared {
                Intrinsic::SharedArrayBufferPrototype
            } else {
                Intrinsic::ArrayBufferPrototype
            })?;
            let pending = if let Some(bytes) = bytes {
                pin!(self.buffers.prepare_bytes(host, self.budget, bytes)).await?
            } else {
                let shape = if shared {
                    Buffer::shared(length, None)
                } else {
                    Buffer::new(length, None)
                }
                .map_err(|_| Fault::Overflow)?;
                pin!(self.buffers.prepare(host, self.budget, shape)).await?
            };

            pin!(self.heap.publish_buffer(pending.ready(), Some(proto), None)).await
        })
        .await;
        self.output(result)
    }

    /// Create a fresh ordinary object. `None` selects a null prototype.
    pub async fn object(&mut self, prototype: Option<ObjectId>) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        self.create_in(self.heap.realm(), ObjectKind::Ordinary, prototype)
            .await
    }

    /// The prototype and the object's associated realm are independent.
    pub async fn object_in(
        &mut self,
        realm: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let realm = self.output(self.heap.realm_of(realm))?;
        self.create_in(realm, ObjectKind::Ordinary, prototype).await
    }

    /// Create a non-callable proxy over an ordinary object.
    pub async fn proxy(
        &mut self,
        target: ObjectId,
        handler: ObjectId,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        if self.output(self.heap.kind(target))? != ObjectKind::Ordinary {
            return self.output(Err(Fault::InvalidState));
        }
        self.output(self.heap.kind(handler))?;

        let result = pin!(async {
            pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
            self.heap.create_proxy(
                self.host,
                self.budget,
                ProxyKind::Object,
                ProxySlots { target, handler },
            )
        })
        .await;
        self.output(result)
    }

    /// Create an intrinsic promise already fulfilled with undefined.
    pub async fn ready_promise(&mut self) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let proto = self.heap.intrinsic(Intrinsic::PromisePrototype)?;
            pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
            let mut batch = self.heap.batch();
            let id = batch.create_promise(
                self.host,
                self.budget,
                jillclimb_heap::FreshPromise::Completed(Ok(())),
                Some(proto),
            )?;
            self.budget.check(self.host)?;
            batch.commit();
            Ok(id)
        })
        .await;
        self.output(result)
    }

    async fn create_in(
        &mut self,
        realm: RealmId,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, OutputError> {
        let result = pin!(async {
            pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
            let mut batch = self.heap.batch();
            let previous = batch.realm();
            batch.enter_realm(realm)?;
            let id = batch.create_object(self.host, self.budget, kind, prototype)?;
            batch.enter_realm(previous)?;
            batch.commit();
            Ok(id)
        })
        .await;
        self.output(result)
    }

    /// Set the prototype of an object created in this host call.
    pub async fn set_prototype(
        &mut self,
        object: ObjectId,
        prototype: ObjectId,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        let result = if object.index() < self.origin.first_slot {
            Err(Fault::InvalidState)
        } else {
            self.heap
                .set_prototype(self.host, self.budget, object, Some(prototype))
                .and_then(|ok| ok.then_some(()).ok_or(Fault::InvalidState))
        };
        self.output(result)
    }

    async fn key(&mut self, key: HostKey<'_>) -> Result<PropertyKey, OutputError> {
        self.begin_output().await?;
        match key {
            HostKey::Name(name) => Ok(PropertyKey::String(self.intern_str(name).await?)),
            HostKey::Index(index) => {
                const DECIMAL_DIGITS: usize = 10;
                let result = pin!(async {
                    pin!(self.heap.reserve(self.host, self.budget, 1, DECIMAL_DIGITS)).await?;
                    self.heap
                        .intern_index(self.host, self.budget, index)
                        .map(PropertyKey::String)
                })
                .await;
                self.output(result)
            }
            HostKey::Interned(key) => {
                let valid = self.heap.check_value(key.value());
                self.output(valid)?;
                Ok(key)
            }
        }
    }

    /// Read an own data field without following prototypes or calling guest
    /// code. Missing fields and accessors give `undefined`. Use this for
    /// private records. Guest property access requires the VM's Get operation.
    pub async fn own_data<'k>(
        &mut self,
        object: ObjectId,
        key: impl Into<HostKey<'k>> + Send,
    ) -> Result<Value, OutputError> {
        let key = self.key(key.into()).await?;
        let result = self.heap.own(self.host, self.budget, object, key);
        Ok(match self.output(result)? {
            Some(Descriptor {
                kind: Kind::Data { value, .. },
                ..
            }) => value,
            _ => Value::Undefined,
        })
    }

    /// Define an own property without inherited setters. Only objects
    /// created since this callback began are writable through this API.
    pub async fn define_data<'k>(
        &mut self,
        object: ObjectId,
        key: impl Into<HostKey<'k>> + Send,
        value: Value,
        attributes: HostAttributes,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        if object.index() < self.origin.first_slot {
            return self.output(Err(Fault::InvalidState));
        }
        // Reject unknown handles before interning can assign new identities.
        self.output(self.heap.kind(object))?;
        let valid = check_value(self.heap, self.integers, value);
        self.output(valid)?;
        let key = self.key(key.into()).await?;
        let descriptor = Descriptor {
            configurable: attributes.configurable,
            enumerable: attributes.enumerable,
            kind: Kind::Data {
                value,
                writable: attributes.writable,
            },
        };
        self.define(object, key, descriptor).await
    }

    async fn define(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> Result<(), OutputError> {
        let result = pin!(async {
            pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
            self.heap
                .define(self.host, self.budget, object, key, descriptor.into())?
                .then_some(())
                .ok_or(Fault::InvalidState)
        })
        .await;
        self.output(result)
    }

    /// Write trusted state, including records from an earlier call. A null
    /// prototype alone does not prove ownership. Never accept a guest target.
    pub async fn put<'k>(
        &mut self,
        object: ObjectId,
        key: impl Into<HostKey<'k>> + Send,
        value: Value,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        if self.output(self.heap.kind(object))? != ObjectKind::Ordinary
            || self.output(self.heap.prototype(object))?.is_some()
        {
            return self.output(Err(Fault::InvalidState));
        }
        self.output(check_value(self.heap, self.integers, value))?;
        let key = self.key(key.into()).await?;
        let old = self.heap.own(self.host, self.budget, object, key);
        let descriptor = match self.output(old)? {
            Some(Descriptor {
                kind: Kind::Data { writable: true, .. },
                configurable,
                enumerable,
            }) => Descriptor {
                configurable,
                enumerable,
                ..Descriptor::data(value)
            },
            Some(_) => return self.output(Err(Fault::InvalidState)),
            None => Descriptor::data(value),
        };
        self.define(object, key, descriptor).await
    }

    /// Define an enumerable accessor on a fresh target without calling it.
    pub async fn define_accessor(
        &mut self,
        object: ObjectId,
        name: &str,
        get: ObjectId,
        set: Option<ObjectId>,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        if object.index() < self.origin.first_slot {
            return self.output(Err(Fault::InvalidState));
        }
        self.output(self.heap.kind(object))?;
        for id in core::iter::once(get).chain(set) {
            if !self.is_callable(Value::Object(id))? {
                return self.output(Err(Fault::InvalidState));
            }
        }
        let key = self.key(HostKey::Name(name)).await?;
        let descriptor = Descriptor {
            enumerable: true,
            configurable: true,
            kind: Kind::Accessor {
                get: Some(get),
                set,
            },
        };
        self.define(object, key, descriptor).await
    }

    /// Freeze an object created by this call.
    pub async fn freeze(&mut self, object: ObjectId) -> Result<(), OutputError> {
        self.begin_output().await?;
        if object.index() < self.origin.first_slot {
            return self.output(Err(Fault::InvalidState));
        }
        let result = self
            .heap
            .set_integrity(self.host, self.budget, object, Integrity::Frozen);
        self.output(result)
    }

    /// Resolve an original intrinsic through bound and proxy targets.
    /// Non-callable objects and revoked proxies have no function realm.
    pub async fn function_intrinsic(
        &mut self,
        function: ObjectId,
        intrinsic: RealmIntrinsic,
    ) -> Result<Option<ObjectId>, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            if !self.heap.kind(function)?.is_callable() {
                return Ok(None);
            }
            let realm =
                jillclimb_function_realm::get_funded(self.host, self.budget, self.heap, function)
                    .await?;
            realm
                .map(|id| self.heap.intrinsic_in(id, intrinsic.into()))
                .transpose()
        })
        .await;
        self.output(result)
    }

    async fn begin_output(&mut self) -> Result<(), OutputError> {
        if self.failure.is_some() {
            return Err(OutputError);
        }
        let result = self.budget.charge_fuel(self.host, 1).await;
        self.output(result)
    }

    fn output<T>(&mut self, result: Result<T, Fault<H::Error>>) -> Result<T, OutputError> {
        if self.failure.is_some() {
            return Err(OutputError);
        }
        result.map_err(|error| {
            *self.failure = Some(error);
            OutputError
        })
    }

    /// The current realm's original global, even if globalThis was replaced.
    pub fn global(&mut self) -> Result<ObjectId, OutputError> {
        self.output(self.heap.intrinsic(Intrinsic::Global))
    }

    /// Resolve an original intrinsic by the object's own realm.
    pub fn associated_intrinsic_by_id(
        &mut self,
        object: ObjectId,
        intrinsic: RealmIntrinsic,
    ) -> Result<ObjectId, OutputError> {
        let realm = self.output(self.heap.realm_of(object))?;
        self.output(self.heap.intrinsic_in(realm, intrinsic.into()))
    }

    pub fn is_callable(&mut self, value: Value) -> Result<bool, OutputError> {
        self.output(check_value(self.heap, self.integers, value))?;
        if let Value::Object(id) = value {
            Ok(self.output(self.heap.kind(id))?.is_callable())
        } else {
            Ok(false)
        }
    }

    pub fn truthy(&mut self, value: Value) -> Result<bool, OutputError> {
        self.output(check_value(self.heap, self.integers, value))?;
        self.output(jillclimb_coerce::to_boolean(self.heap, value))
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
        self.bytes_by_id(object)
    }

    /// The same `BufferSource` checks as `bytes`, for a retained local object.
    pub fn bytes_by_id(&self, object: ObjectId) -> Result<Option<&[u8]>, Fault<H::Error>> {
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

    fn buffer_id(&mut self, object: ObjectId) -> Result<BufferId, Fault<H::Error>> {
        buffer_id(self.host, self.budget, self.heap, object)
    }

    /// Return the storage identity and current argument identity without
    /// invoking guest code. Shared prefixes retain the original owner.
    pub fn mirror_id(&mut self, index: usize) -> Result<MirrorId, Fault<H::Error>> {
        self.mirror_id_by_id(object_argument(self.args, index)?)
    }

    pub fn mirror_id_by_id(&mut self, object: ObjectId) -> Result<MirrorId, Fault<H::Error>> {
        let id = self.buffer_id(object)?;
        mirror_view(self.host, self.budget, self.buffers, id)
    }

    /// Keep the mirror's checked birth identities through the transfer.
    pub fn bound_mirror_by_id(
        &mut self,
        object: ObjectId,
        shared: bool,
        len: usize,
    ) -> Result<DispatchMirror<'_>, Fault<H::Error>> {
        self.before_write()?;
        let id = self.buffer_id(object)?;
        let request = MirrorRequest::view(shared, len);
        let loan = self
            .buffers
            .extension_mirror(self.host, self.budget, id, request)?;
        native_mirror(loan, Publication::new(self.host, self.budget))
    }

    /// Retain this dispatch while the peer supplies storage or fuel.
    pub const fn mirror_payer(&mut self) -> MirrorPayer<'_> {
        MirrorPayer(Publication::new(self.host, self.budget))
    }

    /// The peer authorizes only this exact obsolete memory and buffer.
    pub fn detach_bound<'v>(
        &mut self,
        object: ObjectId,
        obsolete: jillclimb_buffers::ObsoleteMirror<'v>,
    ) -> Result<climb_mirror::PreparedRetirement<'v, ()>, Fault<H::Error>> {
        self.before_write()?;
        climb_mirror::prepare(obsolete, |obsolete| {
            let id = self.buffer_id(object)?;
            self.buffers
                .retirement(self.host, self.budget, id, obsolete)?
                .commit(self.budget)
        })
    }

    /// Convert indexed own data into a fresh private buffer. The service
    /// supplies only the source. It cannot redirect writes into a retained
    /// argument or observe the destination while conversion is suspended.
    /// The inner error belongs to the decoder. Output faults remain sticky.
    pub async fn indexed_buffer<E>(
        &mut self,
        source: ObjectId,
        count: u32,
        decode: fn(Value) -> Result<u8, E>,
    ) -> Result<Result<ObjectId, E>, OutputError> {
        self.output(self.heap.kind(source))?;
        let len = self.output(usize::try_from(count).map_err(|_| Fault::Overflow))?;
        let object = self.buffer(len, false).await?;
        for index in 0..count {
            let value = self.own_data(source, index).await?;
            let offset = self.output(usize::try_from(index).map_err(|_| Fault::Overflow))?;
            let decoded = decode(value);
            let status = self.budget.check(self.host);
            self.output(status)?;
            let byte = match decoded {
                Ok(byte) => byte,
                Err(error) => return Ok(Err(error)),
            };
            self.write_byte_by_id(object, offset, byte)?;
        }
        Ok(Ok(object))
    }

    /// Admit the destination and cancellation before marking its mirror
    /// dirty. No mutable slice escapes to the host.
    fn write_byte_by_id(
        &mut self,
        object: ObjectId,
        index: usize,
        byte: u8,
    ) -> Result<(), OutputError> {
        let result = (|| {
            self.before_write()?;
            let id = self.buffer_id(object)?;
            let end = index.checked_add(1).ok_or(Fault::Overflow)?;
            let bytes = self
                .buffers
                .extension_write(self.host, self.budget, id)?
                .ok_or(Fault::InvalidState)?
                .narrow(index..end)
                .map_err(|_| Fault::InvalidState)?;
            bytes.into_mut().fill(byte);
            Ok(())
        })();
        self.output(result)
    }

    /// Reserve the new view before synchronizing the shared prefix.
    pub async fn prepare_mirror(
        &mut self,
        length: usize,
    ) -> Result<PendingMirror<'a>, OutputError> {
        let object = self.buffer(length, true).await?;
        self.freeze(object).await?;
        Ok(PendingMirror(object, self.invocation))
    }

    /// Keep previous shared views attached when replacing a memory mirror.
    pub async fn alias_mirror(
        &mut self,
        previous: Option<ObjectId>,
        next: PendingMirror<'a>,
        memory: MemoryId,
    ) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            let next = self.buffer_id(next.0)?;

            let previous = match previous {
                Some(object) => Some(SharedPrefix::Mirror(self.buffer_id(object)?, memory)),
                None => None,
            };
            self.buffers
                .bind_prefix(self.host, self.budget, previous, next)
                .await
        })
        .await;
        self.output(result)?;
        Ok(next.0)
    }

    const fn before_write(&self) -> Result<(), Fault<H::Error>> {
        if self.failure.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(())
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

/// Explicit completion or a request for an operation in the active
/// realm. All handles must belong to this running instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NativeResult {
    /// Park a native continuation across a host-selected built-in.
    CallBuiltin {
        builtin: HostBuiltin,
        value: Value,
        resume: HostResume,
    },
    Return(Value),
    Throw(Value),
    /// Run a guest operation on the active VM stack after this host request
    /// ends. A new target requests construction. The VM checks both
    /// constructors before reading array-like arguments and rechecks the
    /// service grant when resuming the original call.
    Call {
        callee: ObjectId,
        receiver: Value,
        new_target: Option<ObjectId>,
        args: HostArguments,
        resume: HostResume,
    },
    /// Resolve the original intrinsic in the function's realm, following
    /// bound and proxy targets without invoking guest code. Only expose
    /// this through a private, trusted binding: intrinsics carry authority.
    FunctionIntrinsic {
        function: ObjectId,
        intrinsic: RealmIntrinsic,
    },
    Error(ErrorKind),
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

/// Values a host can produce without assuming a realm-local identity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Immediate {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
}

impl From<Immediate> for Value {
    fn from(value: Immediate) -> Self {
        match value {
            Immediate::Undefined => Self::Undefined,
            Immediate::Null => Self::Null,
            Immediate::Boolean(b) => Self::Boolean(b),
            Immediate::Number(n) => Self::Number(n),
        }
    }
}

/// Explicit completion or a request for an operation in the active
/// realm. Guest operands are resolved on the initiating invocation.
pub enum HostResult<'a, H: ExtensionHost> {
    Return(Immediate),
    Throw(Immediate),
    /// Forward a value selected by the active call.
    Forward(Forwarded<'a>),
    /// Resolve the original intrinsic in the function's realm, following
    /// bound and proxy targets without invoking guest code. Only expose
    /// this through a private, trusted binding: intrinsics carry authority.
    FunctionIntrinsic(IntrinsicRequest<'a>),
    /// Compact storage and release spare capacity under the active budget.
    /// Every published handle remains a root, so unreachable objects and
    /// cycles can survive collection.
    CollectGarbage,
    /// Drain ready Promise jobs on the active guest stack. If the next
    /// job needs a call slot and none is available, return normally and
    /// leave that job at the front of the queue. A parked body can resume
    /// at the limit. Its attempts to make new calls can throw a `RangeError`.
    /// Leave reactions with an arbitrary result capability to the outer
    /// scheduler. Only the embedder may observe that job's abrupt completion.
    /// This never performs an import, polls an agent or re-enters the interpreter.
    /// While async modules are pending, leave all jobs on the queue so
    /// the outer scheduler can advance their parents after each job.
    RunPromiseJobs,
    /// Throw a new intrinsic error in the running realm.
    Error(ErrorKind),
    /// Evaluate a script in the existing global environment. Requires the
    /// host's string-compilation grant and uses the active realm budget.
    EvaluateScript(ScriptEvaluation<'a>),
    /// Install and return a fresh global or its named group. Requires
    /// `SecondaryRealmPermission`. Instance-wide services, resources
    /// and guest identities remain shared. Only explicit bindings are added.
    CreateRealm(&'static RealmSetup),
    /// Bind one isolated shared array buffer argument to a live host grant.
    /// Return that object to the guest. No data is copied into other agents.
    BindShared(SharedRequest<'a, H>),
    /// Group successive fixed, isolated shared buffers. Indices refer
    /// only to direct arguments of the active call.
    AliasLocalShared(LocalAlias<'a, H>),
    /// Retire a protected fixed mirror supplied to this trusted service.
    DetachMirror(MirrorRetirement<'a, H>),
    /// Detach an ordinary `ArrayBuffer` after the host call finishes.
    /// An absent key is distinct from a present `undefined`.
    DetachArrayBuffer(BufferDetachment<'a>),
}

impl<H: ExtensionHost> HostResult<'_, H> {
    /// A successful terminal reply, without access to native slots or
    /// the state of a callback that still needs to run.
    pub const fn native_returned(&self) -> bool {
        matches!(
            self,
            Self::Forward(Forwarded(Projection::Native { returned: true }))
        )
    }
}

/// A checked reply for VM dispatch. Consumed once, after releasing the
/// call's borrows. Its handles remain local to the invoking instance.
#[derive(Debug)]
pub struct Response(Completion);

impl Response {
    pub const fn into_completion(self) -> Completion {
        self.0
    }
}

/// VM actions after the host call. Requests needing the original argument
/// list or a grant from that call never leave the extension boundary.
#[derive(Debug)]
pub enum Completion {
    CallBuiltin {
        builtin: HostBuiltin,
        value: Value,
        resume: PendingCall,
    },
    Call {
        callee: ObjectId,
        receiver: Value,
        new_target: Option<ObjectId>,
        args: HostArguments,
        resume: PendingCall,
    },

    Return(Value),
    Throw(Value),
    CollectGarbage,
    RunPromiseJobs,
    Error(ErrorKind),
    EvaluateScript(StringId),
    CreateRealm(&'static RealmSetup),
    DetachArrayBuffer {
        buffer: Value,
        key: Option<Value>,
    },
}

/// Data and prototype handles identify the realm that owns the property.
#[derive(Clone, Copy, Debug)]
pub struct OrdinaryProperty {
    prototype: Option<ObjectHandle>,
    function: bool,
    value: OwnValue,
}

impl OrdinaryProperty {
    pub const fn prototype(self) -> Option<ObjectHandle> {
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
    Data(ValueHandle),
}

/// Keep the invocation lifetime on shared requests, including a binding
/// chosen after inspecting the bytes of an isolated buffer.
struct SharedCall<'a, H: HeapHost + BufferHost> {
    invocation: Invocation<'a>,
    host: &'a H,
    heap: &'a mut Heap<H>,
    buffers: &'a mut Buffers<H>,
    args: &'a [Value],
}

impl<'a, H: HeapHost + BufferHost> SharedCall<'a, H> {
    fn buffer_id(&self, budget: &mut Budget, index: usize) -> Result<BufferId, Fault<H::Error>> {
        self.buffer_object(budget, index).map(|(_, id)| id)
    }

    fn buffer_object(
        &self,
        budget: &mut Budget,
        index: usize,
    ) -> Result<(ObjectId, BufferId), Fault<H::Error>> {
        let object = object_argument(self.args, index)?;
        let id = buffer_id(self.host, budget, self.heap(), object)?;
        Ok((object, id))
    }

    const fn host(&self) -> &'a H {
        self.host
    }

    const fn arguments(&self) -> &'a [Value] {
        self.args
    }

    const fn heap(&self) -> &Heap<H> {
        self.heap
    }

    /// Borrow exactly the bytes of a direct, realm-local `BufferSource`.
    /// Never follow proxies, consult properties or expose external storage.
    fn bytes(&self, index: usize) -> Result<Option<&[u8]>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let kind = self.heap().kind(object)?;
        let buffer = if let ObjectKind::TypedArray { buffer, .. }
        | ObjectKind::DataView { buffer, .. } = kind
        {
            buffer
        } else {
            object
        };
        let ObjectKind::ArrayBuffer(id) = self.heap().kind(buffer)? else {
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

    /// Aliases keep the exact buffers and arguments selected by this service.
    const fn alias(
        self,
        budget: &'a mut Budget,
        previous: Option<SharedPrefix<usize>>,
        next: usize,
        mirror: bool,
    ) -> LocalAlias<'a, H> {
        LocalAlias {
            budget,
            mirror,
            call: self,
            previous,
            next,
        }
    }

    fn intrinsic(self, index: usize, intrinsic: Intrinsic) -> Option<IntrinsicRequest<'a>> {
        let Value::Object(function) = self.args.get(index)? else {
            return None;
        };
        Some(IntrinsicRequest(function, intrinsic, self.invocation))
    }

    const fn evaluate(self) -> Option<ScriptEvaluation<'a>> {
        let Some(Value::String(source)) = self.args.first() else {
            return None;
        };
        Some(ScriptEvaluation(source, self.invocation))
    }

    const fn detach_argument(self) -> BufferDetachment<'a> {
        BufferDetachment(self.args, self.invocation)
    }

    /// Writes require an explicitly supplied, mutable, local `ArrayBuffer`.
    fn prepare_write<'b>(
        &'b mut self,
        budget: &'b mut Budget,
        index: usize,
    ) -> Result<Option<LocalWrite<'b>>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let ObjectKind::ArrayBuffer(id) = self.heap().kind(object)? else {
            return Ok(None);
        };
        self.buffers.extension_write(self.host, budget, id)
    }

    /// Inspect a direct shared buffer argument without following proxies or
    /// invoking guest properties. Dormant or revoked grants remain denied.
    fn shared_buffer(
        self,
        budget: &'a mut Budget,
        index: usize,
    ) -> Result<Option<SharedArgument<'a, H>>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        let ObjectKind::ArrayBuffer(buffer) = self.heap().kind(object)? else {
            return Ok(None);
        };
        if let Some(key) = self.buffers.shared_id(self.host, buffer)? {
            return Ok(Some(SharedArgument::Bound(key)));
        }
        let (shape, _) = self.buffers.get(buffer)?;
        if !shape.is_shared() {
            return Ok(None);
        }
        let maximum = (!shape.is_fixed_length()).then_some(shape.max_byte_length());
        Ok(Some(SharedArgument::Isolated(IsolatedShared {
            budget,
            call: self,
            object,
            buffer,
            maximum,
        })))
    }
}

pub enum SharedArgument<'a, H: HeapHost + BufferHost> {
    Isolated(IsolatedShared<'a, H>),
    Bound(SharedId),
}

/// Retain the original storage through the choice to bind or decline it.
pub struct IsolatedShared<'a, H: HeapHost + BufferHost> {
    budget: &'a mut Budget,
    call: SharedCall<'a, H>,
    object: ObjectId,
    buffer: BufferId,
    maximum: Option<usize>,
}

impl<'a, H: HeapHost + BufferHost> IsolatedShared<'a, H> {
    pub fn bytes(&self) -> Result<&[u8], Fault<H::Error>> {
        Ok(self.call.buffers.get(self.buffer)?.1)
    }

    pub const fn maximum(&self) -> Option<usize> {
        self.maximum
    }

    pub const fn bind(self, key: SharedId) -> SharedRequest<'a, H> {
        SharedRequest {
            selected: self,
            key,
        }
    }
}

pub struct IntrinsicRequest<'a>(&'a ObjectId, Intrinsic, Invocation<'a>);
pub struct ScriptEvaluation<'a>(&'a StringId, Invocation<'a>);
pub struct BufferDetachment<'a>(&'a [Value], Invocation<'a>);

pub struct MirrorRetirement<'a, H: HeapHost + BufferHost>(Retirement<'a, H>, &'a mut Budget);

enum Pending {
    Builtin(HostBuiltin, Value, HostResume),
    Native(NativeResult, Option<climb_identity::Identity>),
    Return(Committed),
    Retire,
    Alias,
}

/// Only the active call can commit a realm-local value.
enum Committed {
    Immediate(Immediate),
    Argument(Value),
    Promise(ObjectId),
}

impl From<Committed> for Value {
    fn from(value: Committed) -> Self {
        match value {
            Committed::Immediate(value) => value.into(),
            Committed::Argument(value) => value,
            Committed::Promise(id) => Self::Object(id),
        }
    }
}

enum Retirement<'a, H: HeapHost + BufferHost> {
    Local(SharedCall<'a, H>, usize, Option<MirrorId>),
    Bound(BoundRetirement<'a, H>),
}

pub struct LocalAlias<'a, H: HeapHost + BufferHost> {
    budget: &'a mut Budget,
    mirror: bool,
    call: SharedCall<'a, H>,
    previous: Option<SharedPrefix<usize>>,
    next: usize,
}

pub struct SharedRequest<'a, H: HeapHost + BufferHost> {
    selected: IsolatedShared<'a, H>,
    key: SharedId,
}

/// Release call borrows before inspecting native replies and restoring
/// access to the meter. Only grant operations keep their loans to commit.
enum Reply {
    Builtin,
    Complete(Completion),
    Intrinsic(ObjectId, Intrinsic),
    Root(RootKey),
    Native,
}

impl From<Projection<'_>> for Reply {
    fn from(projection: Projection<'_>) -> Self {
        match projection {
            Projection::Builtin => Self::Builtin,
            Projection::Completion(Ok(value)) => Self::Complete(Completion::Return(value)),
            Projection::Completion(Err(value)) => Self::Complete(Completion::Throw(value)),
            Projection::Native { .. } => Self::Native,
            Projection::Return(value) => Self::Complete(Completion::Return(*value)),
            Projection::Throw(value) => Self::Complete(Completion::Throw(*value)),
            Projection::ReturnIntrinsic(id, _) => {
                Self::Complete(Completion::Return(Value::Object(id)))
            }
            Projection::ReturnRoot(key) => Self::Root(key),
        }
    }
}

struct Units<'a, I, E>(I, &'a mut Option<E>);

impl<H, I, E> Generate<H> for Units<'_, I, E>
where
    H: Host,
    I: Iterator<Item = Result<u16, E>> + Send,
    E: Send,
{
    async fn generate(
        mut self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        output: &mut UnitWriter<'_>,
    ) -> Result<(), Fault<H::Error>> {
        for unit in &mut self.0 {
            let unit = match unit {
                Ok(unit) => unit,
                Err(error) => {
                    // Producer cleanup may clear a stop or raise one.
                    budget.check(host)?;
                    drop(self.0);
                    budget.check(host)?;
                    *self.1 = Some(error);
                    return Err(Fault::InvalidState);
                }
            };
            budget.charge_fuel(host, 1).await?;
            output.push(unit).map_err(Fault::widen)?;
        }
        // The last next() can signal a stop that dropping the iterator clears.
        budget.check(host)
    }
}

/// The initializer and its global name belong to this one setup.
#[must_use]
pub struct Initializer<'a, 'r, H: ExtensionHost> {
    roots: &'r dyn Retain<H::Error>,
    handle: OwnedValue<'r>,
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    callee: ObjectId,
    key: PropertyKey,
}

// Keep the full object record out of the asynchronous dispatch frame.
struct Callee {
    service: ExtensionId,
    binding: Option<ObjectId>,
    method: Option<u32>,
    context: Option<ObjectId>,
}

impl Callee {
    fn resolve<H>(
        heap: &Heap<H>,
        callee: ObjectId,
        new_target: Option<ObjectId>,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let kind = heap.kind(callee)?;
        if let Some(id) = new_target {
            if !matches!(
                kind,
                ObjectKind::HostMethod {
                    constructor: true,
                    ..
                }
            ) {
                return Ok(None);
            }
            heap.kind(id)?;
        }
        let (binding, method, context) = if let ObjectKind::HostMethod {
            binding,
            method,
            context,
            ..
        } = kind
        {
            (Some(binding), Some(method), Some(context))
        } else if let Some(brand) = kind.host_brand() {
            let binding = match brand {
                HostCallable::HtmlDda => None,
                HostCallable::Function | HostCallable::Keyed(_) => Some(callee),
            };
            (binding, None, None)
        } else {
            return Err(Fault::InvalidState);
        };
        let service = heap
            .service(binding.unwrap_or(callee))?
            .ok_or(Fault::MissingCapability(Capability::Extension))?;
        Ok(Some(Self {
            service,
            binding,
            method,
            context,
        }))
    }
}

fn create_function<H>(
    host: &H,
    budget: &mut Budget,
    batch: &mut Batch<'_, H>,
    kind: ObjectKind,
    name: StringId,
    arity: u32,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let proto = batch.intrinsic(Intrinsic::FunctionPrototype)?;
    let id = batch.create_object(host, budget, kind, Some(proto))?;
    define_function_properties(host, budget, batch, id, name, arity)?;
    Ok(id)
}

fn define_function_properties<H>(
    host: &H,
    budget: &mut Budget,
    batch: &mut Batch<'_, H>,
    id: ObjectId,
    name: StringId,
    arity: u32,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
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
    Ok(())
}

/// Stage a binding and its metadata before publishing the final property.
/// Refuse to replace existing own properties or mutate exotic objects.
pub async fn install<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    parent: Option<ObjectId>,
    name: &str,
    installation: Installation,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.funded(budget)?;
    budget.check(host)?;
    let global = heap.intrinsic(Intrinsic::Global)?;
    let parent = parent.unwrap_or(global);
    if !matches!(heap.kind(parent)?, ObjectKind::Ordinary) || !heap.extensible(parent)? {
        return Err(Fault::InvalidState);
    }
    if heap.realm_of(parent)? != heap.realm() {
        return Err(Fault::InvalidState);
    }
    let (binding, constructor) = match installation {
        Installation::Binding(binding) => (binding, None),
        Installation::Constructor(binding, method) => (binding.0, Some(method)),
    };
    let (mut slots, units) = binding.capacity(name)?;
    if constructor.is_some() {
        // The private grant needs one object. Only the public method has metadata.
        slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
    }
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let grant = binding.prepare(host, budget, &mut batch, parent, name, constructor)?;
    budget.check(host)?;
    if !batch.commit_define(host, budget, parent, grant.key, grant.descriptor.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(grant.id)
}

/// Prepare an initializer without making it visible to the guest.
pub async fn initializer<'a, 'r, H>(
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    roots: &'r jillclimb_host_roots::Roots<'_, H>,
    name: &str,
    binding: InitializerBinding,
) -> Result<Initializer<'a, 'r, H>, Fault<H::Error>>
where
    H: ExtensionHost + jillclimb_host_roots::RootHost,
{
    let table = roots.binding()?;
    heap.check_roots(budget, &table)?;
    budget.check(host)?;
    let binding = binding.0;
    let global = heap.intrinsic(Intrinsic::Global)?;
    if !heap.extensible(global)? {
        return Err(Fault::InvalidState);
    }
    let (slots, units) = binding.capacity(name)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let grant = binding.prepare(host, budget, &mut batch, global, name, None)?;
    // A refused revocation handle must roll back the unpublished grant.
    let handle = HostCall::acquire(host, budget, roots, Value::Object(grant.id))?;
    // A failed initializer must leave both the heap and the first
    // candidate table unbound. Only a delivered handle can select it.
    batch.bind_roots(budget, table)?;
    batch.commit();
    Ok(Initializer {
        roots,
        handle,
        host,
        budget,
        heap,
        callee: grant.id,
        key: grant.key,
    })
}

/// Publish only the initializer's fresh object. Setup never runs guest code.
pub async fn initialize<'r, H>(
    prepared: Initializer<'_, 'r, H>,
    integers: &mut BigInts<H>,
    buffers: &mut Buffers<H>,
    collections: &mut Collections<H>,
    epoch: Epoch,
) -> Result<OwnedValue<'r>, Fault<H::Error>>
where
    H: ExtensionHost,
{
    let Initializer {
        roots,
        handle,
        host,
        budget,
        heap,
        callee,
        key,
    } = prepared;
    let stores = HostStores {
        integers,
        buffers,
        collections,
        roots: Some(roots),
        epoch,
    };
    let first = heap.slot_count()?;
    let call = HostFrame {
        receiver: Value::Undefined,
        new_target: None,
        args: ArgumentSlots::borrow(&[]).ok_or(Fault::Overflow)?,
    };
    let result = pin!(invoke(
        host,
        budget,
        heap,
        stores,
        Target::Initialize(InstallEntry(callee)),
        call
    ))
    .await?;
    let Completion::Return(Value::Object(object)) = result.into_completion() else {
        return Err(Fault::InvalidState);
    };
    let global = heap.intrinsic(Intrinsic::Global)?;
    if object.index() < first || heap.own(host, budget, global, key)?.is_some() {
        return Err(Fault::InvalidState);
    }
    let descriptor = Descriptor {
        enumerable: false,
        ..Descriptor::data(Value::Object(object))
    };
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    if !heap.define(host, budget, global, key, descriptor.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(handle)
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
    heap.bind_service(host, budget, id, service)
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
    epoch: Epoch,
) -> Result<Option<OrdinaryProperty>, Fault<H::Error>>
where
    H: ExtensionHost,
{
    heap.funded(budget)?;
    integers.check_account(budget)?;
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
    let descriptor = heap.own_units(host, budget, object, key)?;
    let value = own_value(heap, integers, epoch, descriptor)?;
    budget.check(host)?;
    Ok(Some(OrdinaryProperty {
        prototype: prototype.map(|id| jillclimb_host_value::object(epoch, id)),
        function,
        value,
    }))
}

fn own_value<H>(
    heap: &Heap<H>,
    integers: &BigInts<H>,
    epoch: Epoch,
    descriptor: Option<Descriptor>,
) -> Result<OwnValue, Fault<H::Error>>
where
    H: ExtensionHost,
{
    Ok(match descriptor.map(|d| d.kind) {
        Some(Kind::Data { value, .. }) => {
            check_value(heap, integers, value)?;
            OwnValue::Data(issue(epoch, value))
        }
        Some(Kind::Accessor { .. }) => OwnValue::Accessor,
        None => OwnValue::Absent,
    })
}

/// Check inputs on entry to the realm and again before calling a host
/// service. Charge only through the first invalid receiver or argument.
pub fn check_inputs<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    receiver: Value,
    args: impl IntoIterator<Item = Value>,
) -> Result<(), Fault<H::Error>>
where
    H: ExtensionHost,
{
    heap.funded(budget)?;
    integers.check_account(budget)?;
    for value in core::iter::once(receiver).chain(args) {
        budget.charge(host, Resource::Fuel, 1)?;
        check_value(heap, integers, value)?;
    }
    // The final store loan or iterator step can signal cancellation.
    budget.check(host)
}

/// Invoke the service read from the callee's live internal slot.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    stores: HostStores<'_, H>,
    target: Target,
    call: HostFrame<'_>,
) -> Result<Response, Fault<H::Error>>
where
    H: ExtensionHost,
{
    let role = if matches!(target, Target::Initialize(_)) {
        NativeEntry::Install
    } else {
        NativeEntry::Call
    };
    let (callee, returned) = match target {
        Target::Start(id) | Target::Initialize(InstallEntry(id)) => (id, None),
        Target::Resume(pending, result) => {
            let saved = pending.enter(heap, stores.integers, call)?;
            (
                saved.callee,
                Some((saved.service, saved.authority, saved.state, result)),
            )
        }
    };
    stores.check(heap, budget)?;
    if returned.is_none() {
        stores.check_roots(heap, budget)?;
        budget.charge_fuel(host, 1).await?;
    }
    let Some(Callee {
        service,
        binding,
        method,
        context,
    }) = Callee::resolve(heap, callee, call.new_target)?
    else {
        return Ok(Response(Completion::Error(ErrorKind::Type)));
    };
    let (entry, resumed, suspension) = match returned {
        Some((issued, authority, state, result)) => {
            let (entry, suspension) = match authority {
                Authority::Binding if method.is_some() => return Err(Fault::InvalidState),
                Authority::Binding => (Entry::BindingResume, None),
                Authority::Native(id) => (Entry::Resume, id),
            };
            // A withdrawn native grant cannot be replaced by a plain binding.
            // Recheck at dispatch because charging fuel can suspend.
            if issued != service || (entry.needs_native() && !host.native_service(service)) {
                return Err(Fault::MissingCapability(Capability::Extension));
            }
            stores.check_roots(heap, budget)?;
            budget.enter(host).await?;
            (entry, Some((state, result)), suspension)
        }
        None if method.is_some() => (Entry::Method, None, None),
        None => (Entry::Binding, None, None),
    };
    if let Some((state, Ok(value) | Err(value))) = resumed {
        check_value(heap, stores.integers, state.state)?;
        check_value(heap, stores.integers, value)?;
    } else {
        check_inputs(
            host,
            budget,
            heap,
            stores.integers,
            call.receiver,
            call.args.values().iter().copied(),
        )?;
    }
    // Synchronous input checks may owe fuel. Even admitting zero may suspend.
    pin!(budget.admit_fuel(host, 0))
        .await
        .map_err(Stop::fault)?;
    let (native, origin) = stores.admit(host, heap, budget, entry, service)?;
    let HostStores {
        integers,
        buffers,
        collections,
        roots,
        epoch,
    } = stores;
    let mut pending = None;
    let mut failure = None;
    let mut scope = jillclimb_policy::RequestScope::new(budget, host);
    let (meter, signal) = scope.split();
    let view = HostCall {
        roots,
        epoch,
        callee,
        service,
        integers,
        collections,
        entry,
        native: native.then_some(role),
        origin: &origin,
        binding,
        method,
        context,
        resumed,
        suspension,
        new_target: call.new_target,
        budget: meter,
        failure: &mut failure,
        shared: SharedCall {
            invocation: core::marker::PhantomData,
            host,
            heap,
            buffers,
            args: call.args.values(),
        },
        receiver: &call.receiver,
        pending: &mut pending,
    };
    let response = pin!(signal.poll_request(|| H::extension(HostDispatch(view)))).await;
    let response = match response {
        Err(error) => Err(error),
        Ok(_) if origin.walking_keys.load(Relaxed) => Err(Fault::InvalidState),
        Ok(None) => Ok(None),
        Ok(Some(result)) => Ok(Some(match result {
            HostResult::Return(value) => Reply::Complete(Completion::Return(value.into())),
            HostResult::Throw(value) => Reply::Complete(Completion::Throw(value.into())),
            HostResult::Forward(Forwarded(projection)) => projection.into(),
            HostResult::FunctionIntrinsic(IntrinsicRequest(&function, intrinsic, _)) => {
                Reply::Intrinsic(function, intrinsic)
            }
            HostResult::Error(kind) => Reply::Complete(Completion::Error(kind)),
            HostResult::CreateRealm(setup) => Reply::Complete(Completion::CreateRealm(setup)),
            HostResult::CollectGarbage => Reply::Complete(Completion::CollectGarbage),
            HostResult::RunPromiseJobs => Reply::Complete(Completion::RunPromiseJobs),
            HostResult::BindShared(_)
            | HostResult::DetachMirror(_)
            | HostResult::AliasLocalShared(_)
                if entry.needs_native() =>
            {
                return Err(Fault::InvalidState);
            }
            HostResult::BindShared(request) => {
                let object = pin!(apply(request)).await?;
                return scope.finish(Ok(Response(Completion::Return(Value::Object(object)))));
            }
            HostResult::DetachMirror(request) => {
                request.1.check(host)?;
                detach_mirror(request)?;
                return scope.finish(Ok(Response(Completion::Return(Value::Undefined))));
            }
            HostResult::AliasLocalShared(request) => {
                request.budget.check(host)?;
                let mirror = request.mirror;
                let object = pin!(alias(request)).await?;
                return scope.finish(Ok(Response(Completion::Return(if mirror {
                    Value::Object(object)
                } else {
                    Value::Undefined
                }))));
            }
            HostResult::EvaluateScript(ScriptEvaluation(&source, _)) => {
                Reply::Complete(Completion::EvaluateScript(source))
            }
            HostResult::DetachArrayBuffer(BufferDetachment(args, _)) => {
                Reply::Complete(Completion::DetachArrayBuffer {
                    buffer: args.first().copied().unwrap_or(Value::Undefined),
                    key: args.get(1).copied(),
                })
            }
        })),
    };
    let response = scope.finish(response);
    if let Some(error) = failure {
        return Err(error);
    }
    let result = response?.ok_or(Fault::MissingCapability(Capability::Extension))?;
    let result = admit_reply(
        heap,
        integers,
        (callee, service),
        call,
        entry,
        pending,
        result,
    )?;
    let completion = match result {
        Reply::Complete(completion) => completion,
        Reply::Builtin | Reply::Native => return Err(Fault::InvalidState),
        Reply::Root(key) => Completion::Return(resolve_root(host, budget, roots, key)?),
        Reply::Intrinsic(function, intrinsic) => {
            if !heap.kind(function)?.is_callable() {
                return Ok(Response(Completion::Error(ErrorKind::Type)));
            }
            let Some(realm) =
                jillclimb_function_realm::get_funded(host, budget, heap, function).await?
            else {
                return Ok(Response(Completion::Error(ErrorKind::Type)));
            };
            Completion::Return(Value::Object(heap.intrinsic_in(realm, intrinsic)?))
        }
    };
    finish_dispatch(
        host,
        budget,
        heap,
        integers,
        call.new_target.is_some(),
        completion,
    )
}

/// Recheck the selected key after host cleanup. Unlocking the table can
/// signal cancellation even when the key became stale during the request.
fn resolve_root<H>(
    host: &H,
    budget: &mut Budget,
    roots: Option<&dyn Retain<H::Error>>,
    key: RootKey,
) -> Result<Value, Fault<H::Error>>
where
    H: Host,
{
    let value = roots.ok_or(Fault::InvalidState)?.resolve(key);
    budget.check(host)?;
    value
}

/// Validate guest results on the original stores before handing control back to the VM.
fn finish_dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    construct: bool,
    completion: Completion,
) -> Result<Response, Fault<H::Error>>
where
    H: ExtensionHost,
{
    let check = |value| check_value(heap, integers, value);
    match completion {
        Completion::Return(value) => {
            check(value)?;
            if construct && !matches!(value, Value::Object(_)) {
                return Ok(Response(Completion::Error(ErrorKind::Type)));
            }
        }
        Completion::Throw(value) => check(value)?,
        Completion::EvaluateScript(source) => check(Value::String(source))?,
        Completion::DetachArrayBuffer { buffer, key } => {
            check(buffer)?;
            if let Some(key) = key {
                check(key)?;
            }
        }
        Completion::Call { .. }
        | Completion::CallBuiltin { .. }
        | Completion::Error(_)
        | Completion::CreateRealm(_)
        | Completion::CollectGarbage
        | Completion::RunPromiseJobs => {}
    }
    budget.check(host)?;
    Ok(Response(completion))
}

fn admit_reply<H>(
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    (callee, service): (ObjectId, ExtensionId),
    call: HostFrame<'_>,
    entry: Entry,
    pending: Option<Pending>,
    result: Reply,
) -> Result<Reply, Fault<H::Error>>
where
    H: ExtensionHost,
{
    let callback = |authority, state| Callback {
        authority,
        callee,
        service,
        state,
        receiver: call.receiver,
        new_target: call.new_target,
        arguments: call.args.window(),
    };
    let result = match pending {
        // A cleanup error may replace a terminal return. An outstanding
        // guest callback must keep its continuation even on substitution.
        Some(Pending::Native(NativeResult::Return(_), _))
            if matches!(
                result,
                Reply::Complete(Completion::Error(_) | Completion::Throw(_))
            ) =>
        {
            result
        }
        Some(Pending::Native(native, suspension)) => match native {
            NativeResult::CallBuiltin {
                builtin,
                value,
                resume,
            } => callback(Authority::Native(suspension), resume)
                .builtin(heap, integers, builtin, value)?,
            NativeResult::Return(value) => Reply::Complete(Completion::Return(value)),
            NativeResult::Throw(value) => Reply::Complete(Completion::Throw(value)),
            NativeResult::Call {
                callee: guest,
                receiver,
                new_target,
                args,
                resume,
            } => {
                let check = |value| check_value(heap, integers, value);
                check(Value::Object(guest))?;
                if let Some(id) = new_target {
                    check(Value::Object(id))?;
                }
                check(receiver)?;
                match args {
                    HostArguments::None => {}
                    HostArguments::One(value) => check(value)?,
                    HostArguments::Two(values) => values.into_iter().try_for_each(check)?,
                    HostArguments::Three(values) => values.into_iter().try_for_each(check)?,
                    HostArguments::ArrayLike(id) => check(Value::Object(id))?,
                }
                Reply::Complete(Completion::Call {
                    callee: guest,
                    receiver,
                    new_target,
                    args,
                    resume: callback(Authority::Native(suspension), resume)
                        .suspend(heap, integers)?,
                })
            }
            NativeResult::Error(kind) => Reply::Complete(Completion::Error(kind)),
            NativeResult::FunctionIntrinsic {
                function,
                intrinsic,
            } => Reply::Intrinsic(function, intrinsic.into()),
        },
        // Refusing a fresh request can throw without entering native code.
        // Once guest execution has returned, the service must consume it.
        None if !matches!(entry, Entry::Resume)
            && matches!(
                result,
                Reply::Complete(Completion::Error(_) | Completion::Throw(_))
            ) =>
        {
            result
        }
        // A replacement cannot acknowledge or retire a parked native request.
        _ if entry.needs_native() => return Err(Fault::InvalidState),
        // Ordinary selection is inert until the host returns the reply.
        // A discarded stringify request must never run a guest getter.
        Some(Pending::Builtin(builtin, value, resume)) if matches!(result, Reply::Builtin) => {
            callback(Authority::Binding, resume).builtin(heap, integers, builtin, value)?
        }
        None | Some(Pending::Builtin(..)) => result,
        Some(Pending::Retire) => return Err(Fault::InvalidState),
        Some(_)
            if matches!(
                result,
                Reply::Complete(Completion::Throw(_) | Completion::Error(_))
            ) =>
        {
            result
        }
        Some(Pending::Return(value)) => Reply::Complete(Completion::Return(value.into())),
        Some(Pending::Alias) => Reply::Complete(Completion::Error(ErrorKind::Type)),
    };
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

fn object_argument<E>(args: &[Value], index: usize) -> Result<ObjectId, Fault<E>> {
    let Some(&Value::Object(object)) = args.get(index) else {
        return Err(Fault::InvalidState);
    };
    Ok(object)
}

/// A refused heap loan can stop the dispatch even if its error is handled.
fn buffer_id<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<BufferId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let kind = heap.kind(object);
    budget.check(host)?;
    let ObjectKind::ArrayBuffer(id) = kind? else {
        return Err(Fault::InvalidState);
    };
    Ok(id)
}

fn mirror_view<H>(
    host: &H,
    budget: &mut Budget,
    buffers: &Buffers<H>,
    id: BufferId,
) -> Result<MirrorId, Fault<H::Error>>
where
    H: BufferHost,
{
    let view = buffers.mirror_id(id);
    budget.check(host)?;
    view
}

/// The host explicitly grants an existing private mirror to this service.
/// Never infer authorization from a guest index or saved state.
pub fn authorize_mirror<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    buffers: &mut Buffers<H>,
    object: ObjectId,
    service: ExtensionId,
) -> Result<MirrorKey, Fault<H::Error>>
where
    H: ExtensionHost,
{
    heap.funded(budget)?;
    heap.check_buffers(buffers)?;
    let owner = heap.extension_owner().ok_or(Fault::InvalidState)?;
    let id = buffer_id(host, budget, heap, object)?;
    Ok(MirrorKey {
        owner,
        service,
        view: buffers
            .extension_mirror(host, budget, id, MirrorRequest::Reauthorize)?
            .id(),
    })
}

/// Native publication cannot borrow a plain service's protected block.
const fn native_mirror<'a, E>(
    loan: BoundMirror<'a>,
    publication: Publication<'a>,
) -> Result<DispatchMirror<'a>, Fault<E>> {
    if loan.host_only() {
        return Err(Fault::InvalidState);
    }
    Ok(loan.with_payer(MirrorPayer(publication)))
}

fn detach_mirror<H>(request: MirrorRetirement<'_, H>) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    let budget = request.1;
    match request.0 {
        Retirement::Local(call, index, view) => {
            let view = view.ok_or(Fault::InvalidState)?;
            let id = call.buffer_id(budget, index)?;
            call.buffers.detach_mirror(call.host, budget, id, view)
        }
        Retirement::Bound(loan) => loan.commit(budget),
    }
}

async fn alias<H>(request: LocalAlias<'_, H>) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    let LocalAlias {
        call,
        previous,
        next,
        budget,
        ..
    } = request;
    let previous = match previous {
        None => None,
        Some(SharedPrefix::Local(i)) => Some(SharedPrefix::Local(call.buffer_id(budget, i)?)),
        Some(SharedPrefix::Mirror(i, memory)) => {
            Some(SharedPrefix::Mirror(call.buffer_id(budget, i)?, memory))
        }
    };
    let (object, next) = call.buffer_object(budget, next)?;
    call.buffers
        .bind_prefix(call.host, budget, previous, next)
        .await?;
    Ok(object)
}

async fn apply<H>(request: SharedRequest<'_, H>) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    request.selected.budget.check(request.selected.call.host)?;
    attach(request).await.map_err(|error| match error.reason() {
        Ok(reason) => Fault::SharedBinding(reason),
        Err(fault) => fault.widen(),
    })
}

async fn attach<H>(request: SharedRequest<'_, H>) -> Result<ObjectId, BindError<Infallible>>
where
    H: HeapHost + BufferHost,
{
    let SharedRequest {
        selected:
            IsolatedShared {
                call,
                object,
                buffer,
                budget,
                ..
            },
        key,
    } = request;
    // Host cleanup can revoke the backing; the handle and its bytes must
    // still describe a live, isolated buffer when the grant takes effect.
    let id = eligible(call.host, budget, call.heap(), object).await?;
    if id != buffer {
        return Err(BindError::WrongArgument);
    }
    if call.buffers.shared_id(call.host, id)?.is_some() {
        return Err(BindError::AlreadyBound);
    }
    call.buffers.bind(call.host, budget, id, key).await?;
    Ok(object)
}

/// Registrations belong to a block and byte offset. Replacing a block
/// with an outstanding local wait would orphan the waiter.
pub async fn eligible<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<BufferId, BindError<Infallible>>
where
    H: HeapHost,
{
    budget.poll(host).map_err(Stop::fault)?;
    let ObjectKind::ArrayBuffer(id) = heap.kind_compact(object)? else {
        return Err(BindError::WrongKind);
    };
    for slot in 0..heap.slot_count_compact()? {
        budget.fuel(host, 1).await.map_err(Stop::fault)?;
        if let Some(ObjectKind::Promise(promise)) = heap.object_at_compact(slot)?
            && promise.waiter().is_some_and(|wait| wait.buffer == object)
        {
            return Err(BindError::PendingWait);
        }
    }
    Ok(id)
}
