//! Host functions granted to individual objects in a running realm.
#![no_std]

use core::future::{Future, ready};
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{
    BindingError, BufferHost, BufferId, Buffers, MemoryId, MirrorId, MirrorTransfer, SharedPrefix,
};
use jillclimb_call::{Arguments, Call, ErrorKind, Source};
use jillclimb_collection::{CollectionAccess, CollectionId, Collections, Kind as CollectionKind};
use jillclimb_heap::{
    Batch, Generate, Heap, HeapHost, Integrity, ObjectKind, ProxyKind, ProxySlots, Strings,
    UnitWriter,
};
use jillclimb_host_roots::{HandleId, OwnedValue, Retain};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, RealmId, StringId, Value};

pub use jillclimb_bigint::BigInt;
pub use jillclimb_object_kind::{ExtensionId, HostFunctionKey};
pub use jillclimb_shared_object::{IsolatedShared, SharedArgument, SharedRequest};

// A function, its name, two metadata keys and two descriptors.
const FUNCTION_SLOTS: usize = 6;
const FUNCTION_KEYS: usize = "length".len() + "name".len();

/// Async services are disabled until explicitly implemented by the host
/// and installed by the embedder. A host error bypasses guest handlers.
pub trait ExtensionHost:
    HeapHost + BigIntHost + BufferHost + CollectionAccess<CollectionError = <Self as Host>::Error>
{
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

impl HostBinding {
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
            Self::Function { arity, service } | Self::KeyedFunction { arity, service, .. } => {
                let kind = if let Self::KeyedFunction { key, .. } = self {
                    ObjectKind::KeyedHostFunction {
                        key,
                        service: Some(service),
                    }
                } else {
                    ObjectKind::HostFunction(Some(service))
                };
                create_function(host, budget, batch, kind, name, arity)?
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

/// Built-ins available through [`HostResult::CallBuiltin`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostBuiltin {
    /// `JSON.stringify(value)` may invoke getters and `toJSON`.
    /// It returns a string or `undefined`.
    JsonStringify,
    /// `JSON.parse(value)` may run guest code during string coercion.
    JsonParse,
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

/// Original callee and, for a resumed frame, its guest completion.
pub enum Target {
    Start(ObjectId),
    Resume(ObjectId, HostResume, Result<Value, Value>),
}

pub struct HostStores<'a, H: ExtensionHost> {
    pub integers: &'a mut BigInts<H>,
    pub buffers: &'a mut Buffers<H>,
    pub collections: &'a mut Collections<H>,
    pub roots: Option<&'a dyn Retain<H::Error>>,
}

/// Return `promise` to the guest and persist the functions needed after
/// the callback. Keep each persistent ID with its issuing realm. Claim
/// both IDs there and drop the handles when done, including on cancellation.
/// Dropping a function does not settle the promise.
///
/// Snapshots preserve retained functions and their shared settlement state.
/// External work is not saved. On restore, explicitly claim or discard the
/// saved IDs in the restored realm. Revoking the service prevents new calls
/// but does not revoke these intrinsic functions.
pub struct PendingPromise<'a> {
    pub promise: ObjectId,
    pub resolve: OwnedValue<'a>,
    pub reject: OwnedValue<'a>,
}

/// Scoped access during a host call. Retained handles are valid only
/// in the originating realm. The host must bound its own external work.
pub struct HostCall<'a, H: ExtensionHost> {
    heap: &'a mut Heap<H>,
    budget: &'a mut Budget,
    failure: &'a mut Option<Fault<H::Error>>,
    first_slot: u32,
    binding: Option<ObjectId>,
    method: Option<u32>,
    context: Option<ObjectId>,
    new_target: Option<ObjectId>,
    resumed: Option<(HostResume, Result<Value, Value>)>,
    integers: &'a mut BigInts<H>,
    host: &'a H,
    buffers: &'a mut Buffers<H>,
    collections: &'a mut Collections<H>,
    pending: &'a mut Option<SharedRequest>,
    roots: Option<&'a dyn Retain<H::Error>>,
    receiver: Value,
    args: &'a [Value],
}

impl<'a, H: ExtensionHost> HostCall<'a, H> {
    /// Keep a callback argument or receiver. Persist the returned handle
    /// to hold it beyond this callback, then claim it on the issuing realm
    /// or [release](Self::release) it in a later callback.
    pub fn retain(&mut self, value: Value) -> Result<OwnedValue<'_>, Fault<H::Error>> {
        self.root(value)
    }

    fn root(&mut self, value: Value) -> Result<OwnedValue<'a>, Fault<H::Error>> {
        check_value(self.heap, self.integers, value)?;
        let (root, delta) = self
            .roots
            .ok_or(Fault::InvalidState)?
            .retain(value, jillclimb_host_roots::room(self.budget))?;
        self.budget
            .charge(self.host, Resource::MemoryBytes, delta)?;
        Ok(root)
    }

    /// Release one persisted reference without re-entering JavaScript.
    /// Use an ID from this realm or its authenticated checkpoint.
    /// Returns `Fault::InvalidState` if no persisted reference remains.
    /// Owned handles and other persisted references stay live.
    pub fn release(&self, id: HandleId) -> Result<(), Fault<H::Error>> {
        self.roots.ok_or(Fault::InvalidState)?.release(id)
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
            let kind = ObjectKind::HostMethod {
                binding,
                context,
                method,
                constructor,
            };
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
        let result = pin!(self.collections.set(self.host, self.budget, id, key, value)).await;
        self.output(result)
    }

    fn map_id(&mut self, map: ObjectId, key: Value) -> Result<CollectionId, OutputError> {
        self.output(check_value(self.heap, self.integers, key))?;
        let ObjectKind::Collection(id) = self.output(self.heap.kind(map))? else {
            return self.output(Err(Fault::InvalidState));
        };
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

    /// Intern exactly `len` UTF-16 code units, preserving unpaired surrogates.
    pub async fn utf16(
        &mut self,
        len: usize,
        units: impl Iterator<Item = u16> + Send,
    ) -> Result<StringId, OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            pin!(self.heap.reserve(self.host, self.budget, 1, len)).await?;
            pin!(
                self.heap
                    .generate_string_funded(self.host, self.budget, len, Units(units))
            )
            .await
        })
        .await;
        self.output(result)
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
    pub async fn array(&mut self) -> Result<ObjectId, OutputError> {
        let realm = self.global()?;
        self.array_in(realm).await
    }

    /// Use both the realm and array prototype associated with this object.
    pub async fn array_in(&mut self, realm: ObjectId) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let realm = self.output(self.heap.realm_of(realm))?;
        let proto = self.output(self.heap.intrinsic_in(realm, Intrinsic::ArrayPrototype))?;
        let kind = ObjectKind::Array {
            length: 0,
            writable: true,
        };
        self.create_in(realm, kind, Some(proto)).await
    }

    /// Append an own data property to an array created by this call.
    /// Older arrays and proxies cannot serve as output storage.
    pub async fn push(&mut self, array: ObjectId, value: Value) -> Result<(), OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            if array.index() < self.first_slot {
                return Err(Fault::InvalidState);
            }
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
            let mut pending = if let Some(bytes) = bytes {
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
            pin!(self.heap.reserve(host, pending.budget(), 1, 0)).await?;
            let mut batch = self.heap.batch();
            let kind = ObjectKind::ArrayBuffer(pending.id());
            let object = batch.create_object(host, pending.budget(), kind, Some(proto))?;
            pending.commit()?;
            batch.commit();
            Ok(object)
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
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(ProxySlots { target, handler }),
        };
        self.create_in(self.heap.realm(), kind, None).await
    }

    /// Create a pending intrinsic promise. Invoke either function with
    /// `Realm::call_owned` when idle. The first call wins. Resolution can
    /// run a guest `then` getter immediately. Drive reactions and thenable
    /// jobs with `Realm::run_next_job`.
    pub async fn pending_promise(&mut self) -> Result<PendingPromise<'_>, OutputError> {
        self.begin_output().await?;
        let result = pin!(jillclimb_promise_objects::Capability::intrinsic(
            self.host,
            self.budget,
            self.heap,
        ))
        .await;
        let cap = self.output(result)?;
        let result = self.root(Value::Object(cap.callbacks.resolve));
        let resolve = self.output(result)?;
        let result = self.root(Value::Object(cap.callbacks.reject));
        let reject = self.output(result)?;
        Ok(PendingPromise {
            promise: cap.promise,
            resolve,
            reject,
        })
    }

    /// Create an intrinsic promise already fulfilled with undefined.
    pub async fn ready_promise(&mut self) -> Result<ObjectId, OutputError> {
        self.begin_output().await?;
        let proto = self.output(self.heap.intrinsic(Intrinsic::PromisePrototype))?;
        let id = ObjectId::new(self.output(self.heap.slot_count())?);
        let promise = jillclimb_jobs::Promise::completed(id, Ok(()));
        self.create_in(self.heap.realm(), ObjectKind::Promise(promise), Some(proto))
            .await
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
        let result = if object.index() < self.first_slot {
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
        if object.index() < self.first_slot {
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
        if object.index() < self.first_slot {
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
        if object.index() < self.first_slot {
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

    fn buffer_id(&self, index: usize) -> Result<BufferId, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Err(Fault::InvalidState);
        };
        self.buffer_object(object)
    }

    fn buffer_object(&self, object: ObjectId) -> Result<BufferId, Fault<H::Error>> {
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

    pub fn mirror_id_by_id(&self, object: ObjectId) -> Result<MirrorId, Fault<H::Error>> {
        self.buffers.mirror_id(self.buffer_object(object)?)
    }

    /// Release the detach key only for this memory's private buffer.
    pub fn release_mirror(
        &mut self,
        index: usize,
        memory: MemoryId,
    ) -> Result<(), Fault<H::Error>> {
        self.before_write()?;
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
        self.before_write()?;
        self.buffers
            .sync(self.buffer_id(index)?, shared, memory, transfer)
    }

    /// Sync the current mirror of an explicitly granted memory. The owner
    /// supplies a funded transfer, as for `sync_buffer`.
    pub fn sync_buffer_by_id(
        &mut self,
        object: ObjectId,
        shared: bool,
        memory: MemoryId,
        transfer: MirrorTransfer<'_>,
    ) -> Result<(), Fault<H::Error>> {
        self.before_write()?;
        self.buffers
            .sync(self.buffer_object(object)?, shared, memory, transfer)
    }

    /// Detach an obsolete private mirror after publishing all pending writes.
    pub fn detach_mirror(&mut self, object: ObjectId, memory: MemoryId) -> Result<(), OutputError> {
        let id = self.output(self.buffer_object(object))?;
        let result = self
            .buffers
            .detach_mirror(self.host, self.budget, id, memory);
        self.output(result)
    }

    /// Keep previous shared views attached when replacing a memory mirror.
    pub async fn alias_mirror(
        &mut self,
        previous: Option<ObjectId>,
        next: ObjectId,
        memory: MemoryId,
    ) -> Result<(), OutputError> {
        self.begin_output().await?;
        let result = pin!(async {
            if next.index() < self.first_slot {
                return Err(Fault::InvalidState);
            }
            let next = self.buffer_object(next)?;
            let previous = if let Some(previous) = previous {
                let id = self.buffer_object(previous)?;
                self.budget
                    .charge_fuel(self.host, self.buffers.shape(self.host, id)?.byte_length())
                    .await?;
                Some(SharedPrefix::Mirror(id, memory))
            } else {
                None
            };
            self.buffers.bind_local_shared(self.budget, previous, next)
        })
        .await;
        self.output(result)
    }

    /// Writes require an explicitly supplied, mutable, local `ArrayBuffer`.
    pub fn bytes_mut(&mut self, index: usize) -> Result<Option<&mut [u8]>, Fault<H::Error>> {
        let Some(&Value::Object(object)) = self.args.get(index) else {
            return Ok(None);
        };
        self.bytes_mut_by_id(object)
    }

    const fn before_write(&self) -> Result<(), Fault<H::Error>> {
        if self.failure.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Mutable bytes of a retained local, nonshared `ArrayBuffer`.
    pub fn bytes_mut_by_id(
        &mut self,
        object: ObjectId,
    ) -> Result<Option<&mut [u8]>, Fault<H::Error>> {
        self.before_write()?;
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
        self.before_write()?;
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
    /// Invoke a built-in with one argument in the host function's realm,
    /// without looking up a guest property. Like [`Self::Call`], this releases
    /// the host request before running guest code on the active stack.
    /// Commit effects only after [`HostCall::resumed`] reports success.
    /// Forward guest exceptions with [`Self::Throw`].
    CallBuiltin {
        builtin: HostBuiltin,
        value: Value,
        resume: HostResume,
    },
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

struct Units<I>(I);

impl<H, I> Generate<H> for Units<I>
where
    H: Host,
    I: Iterator<Item = u16> + Send,
{
    async fn generate(
        self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        output: &mut UnitWriter<'_>,
    ) -> Result<(), Fault<H::Error>> {
        for unit in self.0 {
            budget.charge_fuel(host, 1).await?;
            output.push(unit).map_err(Fault::widen)?;
        }
        Ok(())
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
    Ok(id)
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

/// Prepare an initializer without making it visible to the guest.
pub async fn initializer<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    name: &str,
    binding: HostBinding,
) -> Result<(ObjectId, PropertyKey), Fault<H::Error>>
where
    H: ExtensionHost,
{
    budget.check(host)?;
    if !matches!(
        binding,
        HostBinding::Function { .. } | HostBinding::KeyedFunction { .. }
    ) {
        return Err(Fault::InvalidState);
    }
    let global = heap.intrinsic(Intrinsic::Global)?;
    if !heap.extensible(global)? {
        return Err(Fault::InvalidState);
    }
    let (slots, units) = binding.capacity(name)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let grant = binding.prepare(host, budget, &mut batch, global, name)?;
    batch.commit();
    Ok((grant.id, grant.key))
}

/// Publish only the initializer's fresh object. Setup never runs guest code.
pub async fn initialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    stores: HostStores<'_, H>,
    initializer: ObjectId,
    key: PropertyKey,
) -> Result<(), Fault<H::Error>>
where
    H: ExtensionHost,
{
    let first = heap.slot_count()?;
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[],
    };
    let result = pin!(invoke(
        host,
        budget,
        heap,
        stores,
        Target::Start(initializer),
        call
    ))
    .await?;
    let HostResult::Return(Value::Object(object)) = result else {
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
    Ok(())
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
    let (ObjectKind::HostFunction(grant)
    | ObjectKind::KeyedHostFunction { service: grant, .. }
    | ObjectKind::HtmlDda(grant)) = &mut kind
    else {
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
    heap: &mut Heap<H>,
    HostStores {
        integers,
        buffers,
        collections,
        roots,
    }: HostStores<'_, H>,
    target: Target,
    call: Call<'_>,
) -> Result<HostResult, Fault<H::Error>>
where
    H: ExtensionHost,
{
    budget.charge_fuel(host, 1).await?;
    let (callee, resumed) = match target {
        Target::Start(id) => (id, None),
        Target::Resume(id, state, result) => (id, Some((state, result))),
    };
    let kind = heap.kind(callee)?;
    let (binding, method, context, grant) = if let ObjectKind::HostMethod {
        binding,
        method,
        context,
        ..
    } = kind
    {
        (binding, Some(method), Some(context), heap.kind(binding)?)
    } else {
        (callee, None, None, kind)
    };
    if let Some(new_target) = call.new_target {
        if !matches!(
            kind,
            ObjectKind::HostMethod {
                constructor: true,
                ..
            }
        ) {
            return Ok(HostResult::Error(ErrorKind::Type));
        }
        heap.kind(new_target)?;
    }
    let (service, binding) = if let ObjectKind::HostFunction(service)
    | ObjectKind::KeyedHostFunction { service, .. } = grant
    {
        (service, Some(binding))
    } else if let ObjectKind::HtmlDda(service) = kind {
        (service, None)
    } else {
        return Err(Fault::InvalidState);
    };
    let service = service.ok_or(Fault::MissingCapability(Capability::Extension))?;
    if let Some((state, Ok(value) | Err(value))) = resumed {
        check_value(heap, integers, state.state)?;
        check_value(heap, integers, value)?;
    } else {
        check_inputs(host, budget, heap, integers, call.receiver, call.args)?;
    }
    let mut pending = None;
    let mut failure = None;
    pin!(budget.admit_fuel(host, 0))
        .await
        .map_err(jillclimb_policy::Stop::fault)?;
    let view = HostCall {
        roots,
        collections,
        first_slot: heap.slot_count()?,
        binding,
        method,
        context,
        new_target: call.new_target,
        resumed,
        heap,
        budget,
        failure: &mut failure,
        integers,
        host,
        buffers,
        pending: &mut pending,
        receiver: call.receiver,
        args: call.args,
    };
    let response =
        pin!(jillclimb_policy::poll_request(host, || host.extension(service, view))).await;
    let response = budget.finish_request(host, response);
    if let Some(error) = failure {
        return Err(error);
    }
    let result = response?.ok_or(Fault::MissingCapability(Capability::Extension))?;
    let check_value = |value| check_value(heap, integers, value);
    if call.new_target.is_some()
        && !matches!(
            result,
            HostResult::Return(_)
                | HostResult::Throw(_)
                | HostResult::Error(_)
                | HostResult::Call { .. }
                | HostResult::CallBuiltin { .. }
                | HostResult::FunctionIntrinsic { .. }
        )
    {
        return Ok(HostResult::Error(ErrorKind::Type));
    }
    match result {
        HostResult::Call {
            callee,
            receiver,
            new_target,
            args,
            resume,
        } => {
            check_value(Value::Object(callee))?;
            if let Some(id) = new_target {
                check_value(Value::Object(id))?;
            }
            check_value(receiver)?;
            check_value(resume.state)?;
            match args {
                HostArguments::None => {}
                HostArguments::One(value) => check_value(value)?,
                HostArguments::Two(values) => values.into_iter().try_for_each(check_value)?,
                HostArguments::Three(values) => values.into_iter().try_for_each(check_value)?,
                HostArguments::ArrayLike(id) => check_value(Value::Object(id))?,
            }
        }
        HostResult::CallBuiltin { value, resume, .. } => {
            check_value(resume.state)?;
            check_value(value)?;
        }
        HostResult::Return(value) => {
            check_value(value)?;
            if call.new_target.is_some() && !matches!(value, Value::Object(_)) {
                return Ok(HostResult::Error(ErrorKind::Type));
            }
        }
        HostResult::Throw(value) => check_value(value)?,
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
