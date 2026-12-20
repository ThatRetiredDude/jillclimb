//! Opt-in JavaScript bindings for one realm and one WebAssembly store.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::ControlFlow;
use core::pin::pin;

use climb_float::decode_single;
use jillclimb::{
    self as js, ErrorKind, ExtensionHost, ExtensionId, HostArguments, HostBinding, HostResume,
    NativeCall, NativeResult, ObjectId, Realm, Runtime, Value as Js,
};
use jillclimb_extension_definitions::{self as def, Definition, Section};
use jillclimb_extension_execution::{self as execution, Entry, Inputs};
use jillclimb_extension_interface::{
    self as interface, EXCEPTION, INSTANCE as INSTANCE_BRAND, RUNTIME_ERROR,
};
use jillclimb_extension_items as items;
use jillclimb_extension_metadata::{FUNC, GLOBAL, MEMORY, TABLE, TAG, name};
use jillclimb_extension_module as module;
use jillclimb_extension_namespace as namespace;
use jillclimb_extension_operands::{
    MODULE_BRAND, NativeType, Signature, arg, at, invoke, native_global, native_table, number,
    output_fault,
};
use jillclimb_extension_options as options;
use jillclimb_extension_resources::{self as resources, Failure, Image};
use jillclimb_extension_setup as setup;
use jillclimb_extension_snapshot::{Catalog, Grant, ParseMode, Parsed};
use jillclimb_extension_strings as strings;
use jillclimb_extension_values::{
    self as values, ARRAY, STRUCT, bind, cached, field, get, length, ordinal, put, slot,
};
use willclimb::{
    CallbackError, Error, ExceptionId, Extern, FuncAddr, GlobalAddr, Instance, Limits, MemoryAddr,
    Module, Policy, Reference, SignatureAddr, SnapshotReader, SnapshotWriter, Step, Store,
    SyncDirection, TableAddr, TagId, Trap, Value,
};
use willclimb_engine::{self as bridge, BridgeOperand, TableWrite};

pub use jillclimb_extension_snapshot::{
    CatalogEntry, Checkpoint, CheckpointParts, Modules, PairError, RestoreCatalog, RestoreModules,
    SNAPSHOT_VERSION, SavedBinding, SnapshotPair,
};
pub use willclimb::{EmbeddingLimits, SnapshotError};

/// Opt-in [WebAssembly JavaScript interface limits](https://webassembly.github.io/spec/js-api/index.html#limits).
pub const WEB_LIMITS: EmbeddingLimits = EmbeddingLimits {
    module_bytes: 1_073_741_824,
    types: 1_000_000,
    recursion_groups: 1_000_000,
    subtype_depth: 63,
    struct_fields: 10_000,
    functions: 1_000_000,
    imports: 1_000_000,
    exports: 1_000_000,
    globals: 1_000_000,
    tags: 1_000_000,
    function_bytes: 7_654_321,
    parameters: 1_000,
    results: 1_000,
    locals: 50_000,
    fixed_array_elements: 10_000,
    tables: 100_000,
    memories: 100,
    data_segments: 100_000,
    table_minimum: 10_000_000,
    segment_elements: 10_000_000,
    declared_memory_pages: (1 << 37) - 1,
    memory_pages: 262_144,
    table_elements: 10_000_000,
};

const THROW_ERROR: u32 = u32::MAX;

/// One service grant per heap. Hosts must supply `ExtensionHost::OWNERS`.
/// The bridge checks the originating heap and live grant at each dispatch.
/// The host must keep exclusive ownership across refill waits.
pub struct Bridge<'a, H: Modules> {
    state: Service<'a, H>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "the bridge spends its lifetime bound and cannot allocate a box"
)]
enum Service<'a, H: Modules> {
    New {
        host: &'a H,
        policy: Policy,
        limits: Limits,
    },
    Bound(BoundBridge<'a, H>),
}

impl<'a, H: Modules> Bridge<'a, H> {
    pub const fn new(host: &'a H, policy: Policy, limits: Limits) -> Self {
        Self {
            state: Service::New {
                host,
                policy,
                limits,
            },
        }
    }

    /// Restore code and instance state without running any start function.
    /// Authenticate the paired snapshots before restoring either. Restore the
    /// JS realm separately and use [`RevokedBridge::trusted_rebind`] to reconnect it.
    pub async fn restore<B>(
        catalog: &'a mut RestoreCatalog<'_, H>,
        policy: Policy,
        limits: Limits,
        saved: &Checkpoint<B>,
        reader: &mut impl SnapshotReader,
    ) -> Result<RevokedBridge<'a, H, B>, SnapshotError>
    where
        B: Copy,
        H: RestoreModules,
    {
        let state = pin!(jillclimb_extension_snapshot::restore(
            catalog, policy, limits, saved, reader
        ))
        .await?;
        Ok(RevokedBridge { state })
    }

    /// Only a bound store has an identity that can be saved for regrant.
    pub const fn bound(&self) -> Option<&BoundBridge<'a, H>> {
        match &self.state {
            Service::New { .. } => None,
            Service::Bound(bridge) => Some(bridge),
        }
    }

    /// Metered work and live bytes after entry into a defined Wasm function.
    pub fn usage(&self) -> Option<(usize, usize)> {
        let store = &self.bound()?.store;
        store
            .entered_guest()
            .then_some((store.spent(), store.live()))
    }

    /// Keep the one-time catalog and store temporaries off the bound dispatch stack.
    async fn initialize<J>(&mut self, call: &mut NativeCall<'_, J>) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let Service::New {
            host,
            policy,
            limits,
        } = &self.state
        else {
            return Err(Error::InvalidState);
        };
        if !call.is_initializer()
            || call.owner().is_none()
            || call.binding() != Some(call.grant().0.id())
            || call.method_id().is_some()
            || !call.arguments().is_empty()
        {
            return Err(Error::InvalidState);
        }
        let (catalog, store) = Catalog::new(*host, policy.clone(), *limits)?;
        let mut bridge = BoundBridge { catalog, store };
        let api = pin!(bridge.install(call)).await?;
        // Reserve the permanent JS root only after every fallible
        // install operation and the store's final payer check.
        let BoundBridge { catalog, store } = bridge;
        let grant = call.installation().ok_or(Error::InvalidState)?;
        let catalog = catalog.grant(&store, grant)?;
        self.state = Service::Bound(BoundBridge { catalog, store });
        Ok(NativeResult::Return(Js::Object(api)))
    }
    pub async fn dispatch<'call, J>(
        &mut self,
        call: js::HostCall<'call, J>,
    ) -> Result<js::HostResult<'call, J>, Error>
    where
        J: ExtensionHost,
    {
        let mut call = call.native().ok_or(Error::InvalidState)?;
        let result = match &mut self.state {
            Service::New { .. } => pin!(self.initialize(&mut call)).await?,
            Service::Bound(bridge) => {
                if !bridge.catalog.accepts(&call) {
                    return Err(Error::InvalidState);
                }
                let id = call.method_id().ok_or(Error::InvalidState)?;
                pin!(bridge.dispatch(&mut call, id)).await?
            }
        };
        Ok(call.finish(result))
    }
}

/// Restored state without authority to dispatch. Only the identity from
/// the checkpoint used by `Bridge::restore` can be regranted here.
pub struct RevokedBridge<'a, H: Modules, B = SavedBinding> {
    state: jillclimb_extension_snapshot::Restored<'a, H, B>,
}

impl<'a, H: Modules> RevokedBridge<'a, H> {
    /// Authenticate the checkpoint pair and both streams. The saved JS
    /// function must belong to the checkpoint that restored this realm.
    pub fn trusted_rebind<J>(
        self,
        realm: &Realm<'_, J>,
        service: ExtensionId,
    ) -> Result<Bridge<'a, H>, js::ExecutionError<J::Error>>
    where
        J: Runtime,
    {
        let (catalog, store) = self.state.trusted_rebind(realm, service)?;
        Ok(Bridge {
            state: Service::Bound(BoundBridge { catalog, store }),
        })
    }
}

/// An installed private JS binding and the store it owns.
pub struct BoundBridge<'a, H: Modules, G = Grant> {
    catalog: Catalog<'a, H, G>,
    store: Store<'a, H>,
}

impl<'a, H: Modules, G> BoundBridge<'a, H, G> {
    fn module(&self, id: usize) -> Result<&'a Module<H>, Error> {
        self.catalog.module(id)
    }
    async fn wrap<J>(
        &self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        wrapper: Wrapper,
        realm: ObjectId,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let (kind, id) = wrapper.key();
        if let Some(object) = cached(call, ctx, kind, id).await? {
            return Ok(object);
        }
        let object = pin!(self.new_wrapper(call, ctx, wrapper, realm)).await?;
        bind(call, ctx, object, kind, id).await?;
        Ok(object)
    }

    async fn new_wrapper<J>(
        &self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        wrapper: Wrapper,
        realm: ObjectId,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let name = match wrapper {
            Wrapper::Export(Extern::Func(target)) => {
                return pin!(execution::exported_function(
                    &self.store,
                    call,
                    ctx,
                    target,
                    realm
                ))
                .await;
            }
            Wrapper::Struct(_) | Wrapper::Array(_) => {
                let target = call.object(None).await.map_err(output_fault)?;
                call.freeze(target).await.map_err(output_fault)?;
                let handler = field(call, ctx, "opaque").await?;
                return call.proxy(target, handler).await.map_err(output_fault);
            }
            Wrapper::Exception(_) if realm != ctx => {
                let base = field(call, realm, "objectPrototype").await?;
                let proto = interface::fallback(call, ctx, base, EXCEPTION)
                    .await
                    .map_err(output_fault)?;
                return call
                    .object_in(realm, Some(proto))
                    .await
                    .map_err(output_fault);
            }
            Wrapper::Export(Extern::Table(_)) => "Table",
            Wrapper::Export(Extern::Memory(_)) => "Memory",
            Wrapper::Export(Extern::Global(_)) => "Global",
            Wrapper::Export(Extern::Tag(_)) => "Tag",
            Wrapper::Exception(_) => "Exception",
        };
        let ctor = field(call, ctx, name).await?;
        let proto = field(call, ctor, "prototype").await?;
        call.object(Some(proto)).await.map_err(output_fault)
    }
    /// Store only synthetic module IDs in this private cache. A hit must
    /// match the complete binary, including every tag parameter.
    async fn definition<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        image: Image,
    ) -> Result<Option<&'a Module<H>>, Error>
    where
        J: ExtensionHost,
    {
        let cache = field(call, ctx, "definitions").await?;
        let mut section = Section::default();
        let parts = image.get(call)?.binary(&mut section)?;
        let mut key = resources::FNV_OFFSET;
        let mut total = 0usize;
        for bytes in parts {
            total = total.checked_add(bytes.len()).ok_or(Error::Overflow)?;
            self.store.charge(work_units(bytes.len())?).await?;
            for b in bytes {
                key = (key ^ u32::from(*b)).wrapping_mul(resources::FNV_PRIME);
            }
        }
        let first = key;
        loop {
            let candidate = get(call, cache, key).await?;
            if matches!(candidate, Js::Undefined) {
                break;
            }
            let module = self.module(at(&[candidate], 0)?)?;
            let bytes = self.store.metadata(module)?.view().bytes;
            if bytes.len() == total {
                self.store.charge(work_units(total)?).await?;
                let parts = image.get(call)?.binary(&mut section)?;
                if parts
                    .into_iter()
                    .try_fold(bytes, |b, p| b.strip_prefix(p))
                    .is_some()
                {
                    if matches!(image, Image::InvalidInitializer(_)) {
                        return Err(Error::Argument);
                    }
                    return Ok(Some(module));
                }
            }
            key = key.wrapping_add(1);
            if key == first {
                return Err(Error::Overflow);
            }
        }
        let parts = image.get(call)?.binary(&mut section)?;
        // Declaration limits take precedence over an invalid initializer.
        // Validate an uncached definition without keeping its storage.
        let mode = match image {
            Image::InvalidInitializer(_) => ParseMode::Validate,
            Image::Fixed(_) | Image::Signature(_) => ParseMode::Retain,
        };
        let id = match pin!(
            self.catalog
                .parse_parts(&mut self.store, &parts, mode, false, None)
        )
        .await?
        {
            Parsed::Retained(id) => id,
            Parsed::Validated => return Err(Error::Argument),
            Parsed::InvalidModule | Parsed::InvalidBuiltin => return Ok(None),
        };
        put(call, cache, key, Js::Number(number(id)?)).await?;
        self.module(id).map(Some)
    }
}
impl<H: Modules> BoundBridge<'_, H, ()> {
    async fn install<J>(&mut self, call: &mut NativeCall<'_, J>) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let ctx = pin!(setup::capture(call)).await.map_err(output_fault)?;
        let api = pin!(setup::namespace_object(call, ctx))
            .await
            .map_err(output_fault)?;
        let tag = pin!(self.js_tag(call, ctx)).await?;
        call.put(ctx, "jsTag", Js::Object(tag))
            .await
            .map_err(output_fault)?;
        Ok(api)
    }
    async fn js_tag<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let image = Definition::Tag(&[def::EXTERNREF]);
        let module = pin!(self.definition(call, ctx, image.into()))
            .await?
            .ok_or(Error::Argument)?;
        let instance = pin!(self.store.instantiate(module, |_, _, _| None)).await?;
        let tag @ Extern::Tag(_) = self.store.export_at(instance, 0)? else {
            return Err(Error::InvalidState);
        };
        self.wrap(call, ctx, Wrapper::Export(tag), ctx).await
    }
}
impl<'a, H: Modules> BoundBridge<'a, H> {
    /// Export the idle realm while borrowing the bridge. An earlier JS
    /// checkpoint could reuse an externref number still held by this store.
    /// Discard both outputs after any error.
    pub fn snapshot_pair<J, W>(
        &self,
        realm: &Realm<'_, J>,
        heap: &mut W,
        writer: &mut impl SnapshotWriter,
    ) -> Result<SnapshotPair, PairError<J::Error, W::Error>>
    where
        J: Runtime,
        W: js::SnapshotWriter,
    {
        jillclimb_extension_snapshot::save_pair(&self.store, &self.catalog, realm, heap, writer)
    }

    /// Capture the store alone for inspection. Restoring this header
    /// without the JS checkpoint cannot produce a dispatchable bridge.
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, SnapshotError> {
        jillclimb_extension_snapshot::save(&self.store, &self.catalog, writer)
    }

    async fn dispatch<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        id: u32,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        self.store.charge(1).await?;
        if let Some((resume, Ok(error) | Err(error))) = call.resumed()
            && resume.step == THROW_ERROR
        {
            return Ok(NativeResult::Throw(error));
        }
        let ctx = call.context().ok_or(Error::InvalidState)?;
        let result = match id {
            interface::FIRST..=interface::LAST => {
                pin!(interface::dispatch(call)).await.map_err(output_fault)
            }
            namespace::FIRST..=namespace::LAST => {
                let reply = pin!(namespace::dispatch(call))
                    .await
                    .map_err(output_fault)?;
                match reply {
                    namespace::Reply::Publish(reply) => {
                        self.store.check()?;
                        Ok(reply)
                    }
                    namespace::Reply::Forward(reply) => Ok(reply),
                }
            }
            module::FIRST..=module::LAST => pin!(self.module_method(call)).await,
            options::FIRST..=options::LAST => {
                pin!(options::dispatch(call)).await.map_err(output_fault)
            }
            execution::FIRST..=execution::LAST => pin!(self.execution(call, ctx, id)).await,
            resources::FIRST..=resources::LAST => pin!(self.resources(call, ctx, id)).await,
            values::DENY => Ok(NativeResult::Return(Js::Boolean(false))),
            items::ID => pin!(items::dispatch(call, ctx)).await,
            strings::FIRST..=strings::LAST => {
                pin!(strings::dispatch(&mut self.store, call, ctx, id)).await
            }
            _ => Err(Error::InvalidState),
        };
        // JS allocation and conversion can stop the payer after the
        // last Wasm read, even before a read yields for index coercion.
        let reads = matches!(
            id,
            module::FIRST
                ..=module::LAST
                    | options::FIRST..=options::LAST
                    | interface::PROTOTYPE
                    | resources::GLOBAL_VALUE
                    | resources::TABLE_LENGTH
                    | resources::TABLE_GET
                    | resources::EXCEPTION_GET
                    | strings::FROM_ARRAY
        );
        // A parked callback may still request fresh guest work. Check before
        // entering an import, reading its iterator or coercing a result, while
        // preserving completed writes and requests constructing an error.
        let needs_check = match &result {
            Ok(NativeResult::Return(_)) => reads || matches!(id, execution::INSTANCE | items::ID),
            Ok(NativeResult::Call { resume, .. }) => {
                reads
                    || (strings::FIRST..=strings::LAST).contains(&id)
                    || (id == items::ID && resume.step != items::THROW)
                    || (matches!(id, execution::INSTANCE | execution::FUNCTION)
                        && matches!(
                            resume.step,
                            execution::CALLBACK | execution::ITEMS | execution::RESULT
                        ))
                    || (id == execution::INSTANCE
                        && matches!(
                            resume.step,
                            execution::PROTOTYPE | execution::GROUP | execution::IMPORT
                        ))
                    || (resume.step != THROW_ERROR
                        && (resources::FIRST..=resources::LAST).contains(&id))
            }
            Ok(NativeResult::CallBuiltin { .. } | NativeResult::FunctionIntrinsic { .. }) => true,
            Ok(NativeResult::Error(_) | NativeResult::Throw(_)) | Err(_) => false,
        };
        if needs_check {
            self.store.check()?;
        }
        let (name, message) = match result {
            Err(Error::Argument) => return Ok(NativeResult::Error(js::ErrorKind::Type)),
            Err(Error::Trap(willclimb::Trap::TableBounds))
                if (resources::FIRST..=resources::LAST).contains(&id) =>
            {
                return Ok(NativeResult::Error(js::ErrorKind::Range));
            }
            Err(Error::Unlinkable) => ("LinkError", "incompatible WebAssembly import"),
            Err(error @ (Error::Trap(_) | Error::Exhaustion)) => {
                ("RuntimeError", runtime_message(error)?)
            }
            other => return other,
        };
        let root = if id == execution::FUNCTION {
            field(call, ctx, "ctx").await?
        } else {
            ctx
        };
        let message = Js::String(call.intern_str(message).await.map_err(output_fault)?);
        invoke(
            call,
            root,
            name,
            js::HostArguments::One(message),
            THROW_ERROR,
            Js::Undefined,
        )
        .await
        .map_err(output_fault)
    }

    async fn exception<J>(
        &self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        exception: willclimb::HostException,
        realm: ObjectId,
    ) -> Result<Js, Error>
    where
        J: ExtensionHost,
    {
        let tag = get(call, ctx, "jsTag").await?;
        let record = slot(call, ctx, tag).await?.ok_or(Error::InvalidState)?;
        let expected = TagId(at(&[get(call, record, "id").await?], 0)?);
        let actual = bridge::bridge_exception_tag(&self.store, exception)?;
        if actual == expected {
            let selected = bridge::bridge_payload(&self.store, exception)?;
            let v = bridge::bridge_exception_value(&self.store, &selected, 0)?;
            return pin!(self.read(call, ctx, v, realm)).await;
        }
        Ok(Js::Object(
            pin!(self.wrap(call, ctx, Wrapper::Exception(exception.id()), realm)).await?,
        ))
    }

    async fn read<J>(
        &self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        v: Value,
        realm: ObjectId,
    ) -> Result<Js, Error>
    where
        J: ExtensionHost,
    {
        let reference = match v {
            Value::I32(n) => return Ok(Js::Number(f64::from(n))),
            Value::F32(bits) => return Ok(Js::Number(decode_single(bits))),
            Value::F64(bits) => return Ok(Js::Number(f64::from_bits(bits))),
            Value::I64(n) => {
                return call
                    .bigint64(n.cast_unsigned(), true)
                    .await
                    .map_err(output_fault);
            }
            Value::V128(_) => return Err(Error::Argument),
            Value::Ref(Reference::InternalExtern(i)) => {
                Reference::Eq(bridge::bridge_unwrap(&self.store, i)?)
            }
            Value::Ref(r) => r,
        };
        let wrapper = match reference {
            Reference::Null => return Ok(Js::Null),
            Reference::Eq(willclimb::EqRef::I31(n)) => {
                return Ok(Js::Number(f64::from(n.signed())));
            }
            Reference::Host(n) | Reference::Extern(n) => {
                let table = field(call, ctx, "externs").await?;
                if n >= length(call, table).await? {
                    return Err(Error::InvalidState);
                }
                return get(call, table, n).await;
            }
            Reference::Func(i) => Wrapper::Export(Extern::Func(i)),
            Reference::Eq(willclimb::EqRef::Struct(i)) => Wrapper::Struct(i),
            Reference::Eq(willclimb::EqRef::Array(i)) => Wrapper::Array(i),
            Reference::Exn(_) | Reference::InternalExtern(_) => return Err(Error::Argument),
        };
        Ok(Js::Object(
            pin!(self.wrap(call, ctx, wrapper, realm)).await?,
        ))
    }

    async fn module_method<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        use module::Action;
        let action = pin!(module::dispatch(call)).await.map_err(output_fault)?;
        let (options, receiver) = match action {
            Action::Complete(result) => return Ok(result),
            Action::Reflect(id, op) => {
                let module = self.module(id)?;
                let result = pin!(op.read(module, &mut self.store, call)).await?;
                return Ok(NativeResult::Return(result));
            }
            Action::Parse(flags, receiver) => (flags, receiver),
        };
        let Some(bytes) = call.bytes(0).map_err(|_| Error::InvalidState)? else {
            return Ok(NativeResult::Error(js::ErrorKind::Type));
        };
        let mode = if receiver.is_none() || options.duplicate {
            ParseMode::Validate
        } else {
            ParseMode::Retain
        };
        let namespace = options
            .namespace
            .map(|id| call.string(id))
            .transpose()
            .map_err(|_| Error::InvalidState)?;
        let parsed = pin!(self.catalog.parse_parts(
            &mut self.store,
            &[bytes],
            mode,
            options.strings,
            namespace
        ))
        .await?;
        let Some(receiver) = receiver else {
            return Ok(NativeResult::Return(Js::Boolean(
                !options.duplicate && matches!(parsed, Parsed::Validated),
            )));
        };
        let Parsed::Retained(id) = parsed else {
            return pin!(module::rejected(
                call,
                !matches!(parsed, Parsed::InvalidModule)
            ))
            .await
            .map_err(output_fault);
        };
        let module = self.module(id)?;
        pin!(module::publish(
            call,
            &mut self.store,
            module,
            options,
            receiver
        ))
        .await
    }

    async fn execution<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        context: ObjectId,
        id: u32,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let (ctx, realm) = if id == execution::FUNCTION {
            (
                field(call, context, "ctx").await?,
                field(call, context, "realm").await?,
            )
        } else {
            (context, context)
        };
        let (step, state, result) = match call.resumed() {
            Some((r, result)) => (r.step, r.state, result),
            None => (execution::START, Js::Undefined, Ok(Js::Undefined)),
        };
        let mut entry = Entry {
            ctx,
            realm,
            base: self.store.suspension_depth(),
            receiver: Js::Undefined,
        };
        if matches!(
            step,
            execution::CALLBACK
                | execution::ITEMS
                | execution::RESULT
                | execution::CALLBACK_ERROR
                | execution::NOTIFY_VIEW
                | execution::NOTIFIED
        ) {
            let state = execution::obj(state)?;
            entry.base = execution::size(get(call, state, "base").await?)?;
            entry.receiver = get(call, state, "receiver").await?;
            let suspension = bridge::bridge_suspension(
                &self.store,
                call.suspension().ok_or(Error::InvalidState)?,
                entry.base,
            )?;
            let reply =
                pin!(self.continue_entry(call, entry, state, step, result, &suspension)).await;
            if reply.as_ref().is_err_and(|e| !terminal(e))
                && self.store.suspension_depth() > entry.base
            {
                // run() may have parked another callback at this same depth.
                let current = bridge::bridge_suspension(
                    &self.store,
                    call.suspension().ok_or(Error::InvalidState)?,
                    entry.base,
                )?;
                self.store.abandon(&current)?;
            }
            return reply;
        }
        let value = match result {
            Err(reason) => return Ok(NativeResult::Throw(reason)),
            Ok(value) => value,
        };
        match step {
            execution::THROW => return Ok(NativeResult::Throw(value)),
            execution::TRAP_OBJECT => {
                return execution::request(
                    call,
                    ctx,
                    "setPrototypeOf",
                    HostArguments::Two([value, state]),
                    execution::THROW,
                    Js::Undefined,
                )
                .await;
            }
            _ => {}
        }
        if id == execution::INSTANCE {
            return pin!(self.instantiate(call, entry, step, state, value)).await;
        }
        let function = FuncAddr(execution::size(get(call, context, "id").await?)?);
        let target = SignatureAddr::Func(function);
        if step == execution::START {
            execution::check_signature(&mut self.store, target).await?;
        }
        let state = if let Js::Object(id) = state {
            Some(id)
        } else {
            None
        };
        let converted = (step == execution::PARAMETER).then_some(value);
        let inputs = pin!(Self::convert_sequence(
            (&mut self.catalog, &mut self.store),
            call,
            entry,
            target,
            Inputs::Arguments,
            state,
            converted
        ))
        .await?;
        let inputs = match inputs {
            ControlFlow::Break(result) => {
                // Preparing the JS call may have stopped Wasm. Do not run
                // guest coercion until its payer admits the request.
                self.store.check()?;
                return Ok(result);
            }
            ControlFlow::Continue(inputs) => inputs,
        };
        pin!(resources::sync_memories(
            &mut self.store,
            call,
            ctx,
            SyncDirection::Publish
        ))
        .await?;
        let step = pin!(bridge::bridge_call(&mut self.store, function, inputs)).await;
        pin!(self.run(call, entry, step)).await
    }

    async fn instantiate<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        mut entry: Entry,
        step: u32,
        state: Js,
        value: Js,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let ctx = entry.ctx;
        let module_arg = arg(call, 0);
        let m = slot(call, ctx, module_arg).await?.ok_or(Error::Argument)?;
        if get(call, m, "kind").await? != MODULE_BRAND {
            return Err(Error::Argument);
        }
        let module = self.module(execution::size(get(call, m, "id").await?)?)?;
        let imports = arg(call, 1);
        if step == execution::START {
            let target = call.new_target().ok_or(Error::Argument)?;
            if !matches!(imports, Js::Object(_) | Js::Undefined) {
                return Err(Error::Argument);
            }
            let ctor = get(call, ctx, "Instance").await?;
            return execution::request(
                call,
                ctx,
                "prototype",
                HostArguments::Three([Js::Object(target), ctor, execution::brand(INSTANCE_BRAND)]),
                execution::PROTOTYPE,
                Js::Undefined,
            )
            .await;
        }
        let view = *self.store.metadata(module)?.view();
        let (state, mut i) = if step == execution::PROTOTYPE {
            if self.store.begin_import_checks(module)? != 0 && imports == Js::Undefined {
                return Err(Error::Argument);
            }
            let receiver = call
                .object(Some(execution::obj(value)?))
                .await
                .map_err(output_fault)?;
            let state = call.object(None).await.map_err(output_fault)?;
            put(call, state, "receiver", Js::Object(receiver)).await?;
            (state, 0)
        } else {
            let state = execution::obj(state)?;
            (state, execution::size(get(call, state, "index").await?)?)
        };
        if step == execution::GROUP {
            if !matches!(value, Js::Object(_)) {
                return Err(Error::Argument);
            }
            let span = view.imports.get(i).ok_or(Error::InvalidState)?.name;
            let key = name(&view, &mut self.store, span).await?;
            let key = Js::String(call.intern_str(key).await.map_err(output_fault)?);
            return execution::request(
                call,
                ctx,
                "get",
                HostArguments::Two([value, key]),
                execution::IMPORT,
                Js::Object(state),
            )
            .await;
        }
        let hidden = field(call, m, "hidden").await?;
        let mut found = (step == execution::IMPORT).then_some(value);
        while let Some(import) = view.imports.get(i) {
            let key = ordinal(i)?;
            let value = if let Some(value) = found.take() {
                value
            } else {
                let value = get(call, hidden, key).await?;
                if value == Js::Undefined {
                    put(call, state, "index", execution::num(i)?).await?;
                    let key = name(&view, &mut self.store, import.module).await?;
                    let key = Js::String(call.intern_str(key).await.map_err(output_fault)?);
                    return execution::request(
                        call,
                        ctx,
                        "get",
                        HostArguments::Two([imports, key]),
                        execution::GROUP,
                        Js::Object(state),
                    )
                    .await;
                }
                value
            };
            pin!(execution::check_import(
                &mut self.store,
                call,
                ctx,
                module,
                i,
                value
            ))
            .await?;
            put(call, state, key, value).await?;
            i = i.checked_add(1).ok_or(Error::Overflow)?;
        }
        entry.receiver = get(call, state, "receiver").await?;
        self.sync_memories(call, ctx, SyncDirection::Publish)
            .await?;
        let Some(admission) = admit(&mut self.store, module)? else {
            return Ok(NativeResult::Error(ErrorKind::Range));
        };
        let result = pin!(execution::link(admission, call, ctx, state, hidden)).await;
        pin!(self.run(call, entry, result)).await
    }

    async fn finish_instance<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        entry: Entry,
        instance: Instance,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let ctx = entry.ctx;
        let input = arg(call, 0);
        let m = slot(call, ctx, input).await?.ok_or(Error::InvalidState)?;
        let id = execution::size(get(call, m, "id").await?)?;
        let linked = bridge::BridgeExports::new(&self.store, instance, id)?;
        let exports = call.object(None).await.map_err(output_fault)?;
        for i in 0..linked.count() {
            let (key, ext) = linked.read(&mut self.store, i).await?;
            let value = pin!(self.wrap(call, ctx, Wrapper::Export(ext), ctx)).await?;
            put(call, exports, key, Js::Object(value)).await?;
        }
        call.freeze(exports).await.map_err(output_fault)?;
        let record = bind(
            call,
            ctx,
            execution::obj(entry.receiver)?,
            INSTANCE_BRAND,
            instance.index(),
        )
        .await?;
        put(call, record, "exports", Js::Object(exports)).await?;
        Ok(NativeResult::Return(entry.receiver))
    }

    // Guest coercions can reenter and overwrite the native input buffer.
    // Keep just their results in the continuation. After the last coercion
    // rebuild the prefix once, without invoking any guest operation again.
    async fn convert_sequence<'b, J>(
        (catalog, store): (&'b mut Catalog<'a, H, Grant>, &mut Store<'a, H>),
        call: &mut NativeCall<'_, J>,
        entry: Entry,
        target: SignatureAddr,
        source: Inputs,
        state: Option<ObjectId>,
        converted: Option<Js>,
    ) -> Result<ControlFlow<NativeResult, &'b [Value]>, Error>
    where
        J: ExtensionHost,
    {
        let signature = Signature::exported(store, target)?;
        let (types, step) = match source {
            Inputs::Arguments => (signature.parameters(), execution::PARAMETER),
            Inputs::Payload(_) => (signature.parameters(), resources::PAYLOAD),
            Inputs::Callback(_) => (signature.results(), execution::RESULT),
        };
        let mut bank = Some(catalog);
        let mut inputs = None;
        let mut i = if let Some(value) = converted {
            let state = state.ok_or(Error::InvalidState)?;
            let i = execution::size(get(call, state, "index").await?)?;
            put(call, state, ordinal(i)?, value).await?;
            i
        } else {
            inputs = Some(
                bank.take()
                    .ok_or(Error::InvalidState)?
                    .inputs(store, types.arity())
                    .await?,
            );
            0
        };
        let mut replay = converted.map(|_| 0);
        let mut converted = converted;
        while i < types.arity() {
            let tag = types.at(i)?;
            let value = if let Some(value) = converted.take() {
                value
            } else {
                let v = execution::input(call, source, i).await?;
                if let Some(mut action) =
                    values::conversion(call, entry.realm, tag, v, step, Js::Undefined).await?
                {
                    let state = match state {
                        Some(s) => s,
                        None => call.object(None).await.map_err(output_fault)?,
                    };
                    put(call, state, "index", execution::num(i)?).await?;
                    let NativeResult::Call { resume, .. } = &mut action else {
                        return Err(Error::InvalidState);
                    };
                    resume.state = Js::Object(state);
                    return Ok(ControlFlow::Break(action));
                }
                v
            };
            let next = i.checked_add(1).ok_or(Error::Overflow)?;
            // A later coercion can throw or reenter and intern this value.
            // Rebuild only the unpublished suffix once every operand passes.
            if (next < types.arity() || replay.is_some()) && values::deferred(tag, value) {
                replay = Some(replay.unwrap_or(i));
                i = next;
                continue;
            }
            let decoded = values::encode(call, entry.ctx, tag, value).await?;
            if tag.concrete() && value != Js::Null {
                let v = values::value(store, decoded).await?;
                let operand = if matches!(source, Inputs::Callback(_)) {
                    BridgeOperand::CallbackResult(store.pending_call()?, i)
                } else {
                    BridgeOperand::Parameter(target, i)
                };
                operand.check(store, v).await?;
            }
            if replay.is_none() {
                let value = values::value(store, decoded).await?;
                inputs.as_mut().ok_or(Error::InvalidState)?.push(value)?;
            }
            i = next;
        }
        if let Some(start) = replay {
            if let Some(bank) = bank {
                inputs = Some(bank.inputs(store, types.arity()).await?);
            }
            for i in start..types.arity() {
                let key = ordinal(i)?;
                let v = if let Some(state) = state
                    && call.owns_index(state, key).await.map_err(output_fault)?
                {
                    get(call, state, key).await?
                } else {
                    execution::input(call, source, i).await?
                };
                let decoded = values::encode(call, entry.ctx, types.at(i)?, v).await?;
                let value = values::value(store, decoded).await?;
                inputs.as_mut().ok_or(Error::InvalidState)?.push(value)?;
            }
        }
        Ok(ControlFlow::Continue(
            inputs.ok_or(Error::InvalidState)?.finish()?,
        ))
    }

    async fn run<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        entry: Entry,
        mut result: Result<Step, Error>,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let Entry { ctx, realm, .. } = entry;
        loop {
            // A terminal fault can retire the store. Accessing a mirror then
            // would replace the original fault with InvalidState.
            if let Err(error) = &result
                && terminal(error)
            {
                return Err(*error);
            }
            // The previous suspension may already be retired. Remember its
            // replacement before mirror refresh or callback preparation can fail.
            match &result {
                Ok(Step::Call(callback)) => {
                    call.suspend(bridge::bridge_identity(callback.suspension()))
                }
                Ok(Step::Notify(notice)) => {
                    call.suspend(bridge::bridge_identity(notice.suspension()))
                }
                Ok(Step::Return | Step::Instance(_)) | Err(_) => {}
            }
            self.sync_memories(call, ctx, SyncDirection::Refresh)
                .await?;
            let step = match result {
                Err(Error::Exception(exception)) => {
                    let reason = pin!(self.exception(call, ctx, exception, realm)).await?;
                    return Ok(NativeResult::Throw(reason));
                }
                Err(error @ (Error::Trap(_) | Error::Exhaustion)) if realm != ctx => {
                    let base = field(call, realm, "errorPrototype").await?;
                    let proto = interface::fallback(call, ctx, base, RUNTIME_ERROR)
                        .await
                        .map_err(output_fault)?;
                    let msg = Js::String(
                        call.intern_str(runtime_message(error)?)
                            .await
                            .map_err(output_fault)?,
                    );
                    return execution::request(
                        call,
                        realm,
                        "Error",
                        HostArguments::One(msg),
                        execution::TRAP_OBJECT,
                        Js::Object(proto),
                    )
                    .await;
                }
                other => other?,
            };
            match step {
                Step::Return => {
                    let v = match self.store.values()?.raw().len() {
                        0 => Js::Undefined,
                        1 => {
                            let value = self.store.value(0)?.map_ref(willclimb::HostRef::raw);
                            pin!(self.read(call, ctx, value, realm)).await?
                        }
                        _ => Js::Object(pin!(self.read_values(call, ctx, realm, None)).await?),
                    };
                    // JS result allocation may have stopped the payer after
                    // execution. Refuse the reply without replaying effects.
                    self.store.check()?;
                    return Ok(NativeResult::Return(v));
                }
                Step::Instance(instance) => {
                    return pin!(self.finish_instance(call, entry, instance)).await;
                }
                Step::Call(callback) => {
                    let key = callback.key();
                    let function = SignatureAddr::Func(callback.function());
                    let callbacks = field(call, ctx, "callbacks").await?;
                    let record = execution::obj(get(call, callbacks, key).await?)?;
                    let realm = field(call, record, "realm").await?;
                    let state = execution::suspension(call, entry).await?;
                    put(call, state, "callback", Js::Object(record)).await?;
                    match execution::check_signature(&mut self.store, function).await {
                        Ok(()) => {}
                        Err(Error::Argument) => {
                            return execution::callback_error(call, realm, state).await;
                        }
                        Err(e) => return Err(e),
                    }
                    let args = pin!(self.read_values(call, ctx, realm, Some(&callback))).await?;
                    let function = get(call, record, "fn").await?;
                    return execution::request(
                        call,
                        realm,
                        "apply",
                        HostArguments::Three([function, Js::Undefined, Js::Object(args)]),
                        execution::CALLBACK,
                        Js::Object(state),
                    )
                    .await;
                }
                Step::Notify(notice) => {
                    let wake = self.store.notification(&notice)?;
                    let (memory, address, count) = (wake.memory, wake.address, wake.count);
                    // A waitAsync registration can only cover the exposed prefix.
                    if let Some(wrapper) = cached(call, ctx, MEMORY, memory).await?
                        && let Some(r) = slot(call, ctx, Js::Object(wrapper)).await?
                        && let Js::Object(buffer) = get(call, r, "buffer").await?
                        && address < execution::size(get(call, r, "size").await?)?
                    {
                        let state = execution::suspension(call, entry).await?;
                        put(call, state, "limit", Js::Number(f64::from(count))).await?;
                        let ctor = field(call, ctx, "Int32Array").await?;
                        self.store.check()?;
                        return Ok(NativeResult::Call {
                            callee: ctor,
                            receiver: Js::Undefined,
                            new_target: Some(ctor),
                            args: HostArguments::Three([
                                Js::Object(buffer),
                                execution::num(address)?,
                                Js::Number(1.0),
                            ]),
                            resume: HostResume {
                                step: execution::NOTIFY_VIEW,
                                state: Js::Object(state),
                            },
                        });
                    }
                    result = pin!(bridge::bridge_resume(
                        self.store.reply_to(notice.suspension())?,
                        Ok(&[Value::I32(0)])
                    ))
                    .await;
                }
            }
        }
    }

    async fn read_values<J>(
        &self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        realm: ObjectId,
        callback: Option<&willclimb::Callback>,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let array = call.array_in(realm).await.map_err(output_fault)?;
        let count = match callback {
            Some(c) => self.store.arguments(c)?.raw().len(),
            None => self.store.values()?.raw().len(),
        };
        for i in 0..count {
            let v = match callback {
                Some(c) => self.store.argument(c, i)?,
                None => self.store.value(i)?,
            }
            .map_ref(willclimb::HostRef::raw);
            let js = pin!(self.read(call, ctx, v, realm)).await?;
            call.push(&array, js).await.map_err(output_fault)?;
        }
        array.finish(call).map_err(output_fault)
    }

    async fn continue_entry<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        entry: Entry,
        state: ObjectId,
        step: u32,
        result: Result<Js, Js>,
        suspension: &willclimb::Suspension,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        let ctx = entry.ctx;
        let mut thrown = None;
        let mut operands: &[Value] = &[];
        if matches!(step, execution::NOTIFY_VIEW | execution::NOTIFIED) {
            let value = match result {
                Ok(value) => value,
                Err(reason) => {
                    self.store.abandon(suspension)?;
                    return Ok(NativeResult::Throw(reason));
                }
            };
            if step == execution::NOTIFY_VIEW {
                let limit = get(call, state, "limit").await?;
                let request = execution::request(
                    call,
                    ctx,
                    "notify",
                    HostArguments::Three([value, Js::Number(0.0), limit]),
                    execution::NOTIFIED,
                    Js::Object(state),
                )
                .await?;
                // Preparing the handoff can stop the payer. Once Atomics.notify
                // runs, selecting a waiter cannot be undone.
                self.store.check()?;
                return Ok(request);
            }
            let mut inputs = self.catalog.inputs(&mut self.store, 1).await?;
            inputs.push(Value::I32(ordinal(execution::size(value)?)?.cast_signed()))?;
            operands = inputs.finish()?;
        } else {
            let record = field(call, state, "callback").await?;
            let realm = field(call, record, "realm").await?;
            match result {
                Err(reason) => thrown = Some(reason),
                Ok(value) if step == execution::CALLBACK_ERROR => thrown = Some(value),
                Ok(value) => {
                    let target = SignatureAddr::Func(self.store.pending_call()?);
                    let n = bridge::bridge_signature(&self.store, target)?.results.len();
                    if step == execution::CALLBACK && n > 1 {
                        return execution::request(
                            call,
                            ctx,
                            "items",
                            HostArguments::Two([value, Js::Object(realm)]),
                            execution::ITEMS,
                            Js::Object(state),
                        )
                        .await;
                    }
                    let inputs = if step == execution::RESULT {
                        field(call, state, "inputs").await?
                    } else {
                        let inputs = if step == execution::ITEMS {
                            let items = execution::obj(value)?;
                            if execution::size(get(call, items, "length").await?)? != n {
                                return execution::callback_error(call, realm, state).await;
                            }
                            items
                        } else {
                            let items = call.object(None).await.map_err(output_fault)?;
                            if n == 1 {
                                put(call, items, 0_u32, value).await?;
                            }
                            items
                        };
                        put(call, state, "inputs", Js::Object(inputs)).await?;
                        inputs
                    };
                    let converted = (step == execution::RESULT).then_some(value);
                    let converted_result = pin!(Self::convert_sequence(
                        (&mut self.catalog, &mut self.store),
                        call,
                        Entry { realm, ..entry },
                        target,
                        Inputs::Callback(inputs),
                        Some(state),
                        converted
                    ))
                    .await;
                    match converted_result {
                        Ok(ControlFlow::Break(next)) => return Ok(next),
                        Ok(ControlFlow::Continue(rows)) => operands = rows,
                        Err(Error::Argument) => {
                            return execution::callback_error(call, realm, state).await;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        pin!(resources::sync_memories(
            &mut self.store,
            call,
            ctx,
            SyncDirection::Publish
        ))
        .await?;
        let reply = if let Some(value) = thrown {
            let record = field(call, state, "callback").await?;
            if get(call, record, "builtin").await? == Js::Boolean(true) {
                Err(CallbackError::Trap(Trap::Unreachable))
            } else {
                Err(CallbackError::Exception(
                    pin!(self.thrown(call, ctx, value)).await?,
                ))
            }
        } else {
            Ok(operands)
        };
        let result = pin!(bridge::bridge_resume(
            self.store.reply_to(suspension)?,
            reply
        ))
        .await;
        pin!(self.run(call, entry, result)).await
    }

    async fn thrown<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        value: Js,
    ) -> Result<willclimb::HostException, Error>
    where
        J: ExtensionHost,
    {
        if let Some(r) = slot(call, ctx, value).await?
            && get(call, r, "kind").await? == execution::brand(EXCEPTION)
        {
            return bridge::bridge_exception_at(
                &self.store,
                ExceptionId(execution::size(get(call, r, "id").await?)?),
            );
        }
        let tag = get(call, ctx, "jsTag").await?;
        let r = slot(call, ctx, tag).await?.ok_or(Error::InvalidState)?;
        let id = execution::size(get(call, r, "id").await?)?;
        let arg = values::value(
            &mut self.store,
            values::encode(call, ctx, NativeType::EXTERN, value).await?,
        )
        .await?;
        let tag = bridge::bridge_tag(&self.store, TagId(id))?;
        bridge::bridge_exception(&mut self.store, tag, &[arg]).await
    }

    async fn resources<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        id: u32,
    ) -> Result<NativeResult, Error>
    where
        J: ExtensionHost,
    {
        use resources::Action;
        let action = pin!(resources::dispatch(&mut self.store, call, ctx, id)).await;
        let result = match action {
            Err(err) => Err(err),
            Ok(action) => match action {
                Action::Complete(result) => Ok(result),
                Action::Read(global) => {
                    let value = self.store.global(global)?.map_ref(willclimb::HostRef::raw);
                    Ok(NativeResult::Return(
                        self.read(call, ctx, value, ctx).await?,
                    ))
                }
                Action::GlobalInput(record, t, v) => {
                    pin!(self.global_input(call, ctx, record, id, t, v)).await
                }
                Action::Write(state, v) => pin!(self.write_global(call, ctx, state, id, v)).await,
                Action::Construct(state, receiver) => {
                    pin!(self.new_resource(call, ctx, state, id, receiver)).await
                }
                Action::Indexed(state, index) => {
                    pin!(self.indexed(call, ctx, state, id, index)).await
                }
                Action::Payload(state, v) => pin!(self.payload(call, ctx, state, Some(v))).await,
            },
        };
        match result {
            Ok(result) => Ok(result),
            Err(Failure::Wasm(error)) => Err(error),
            Err(Failure::Range) => Ok(NativeResult::Error(ErrorKind::Range)),
        }
    }

    async fn new_resource<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        receiver: ObjectId,
    ) -> Result<NativeResult, Failure>
    where
        J: ExtensionHost,
    {
        let ext = match id {
            resources::GLOBAL => {
                let t =
                    NativeType::constructor(resources::code(call.own_data(state, "type").await?)?)?;
                let value = resources::initial(call, t).await?;
                return self.global_input(call, ctx, state, id, t, value).await;
            }
            resources::TABLE => Extern::Table(pin!(self.new_table(call, ctx, state)).await?),
            resources::MEMORY => {
                let bounds = resources::memory_bounds(call, state).await?;
                let module = pin!(self.definition(call, ctx, Definition::Memory(bounds).into()))
                    .await?
                    .ok_or(Failure::Range)?;
                let memory @ Extern::Memory(_) = pin!(self.allocate_resource(module)).await? else {
                    return Err(Error::InvalidState.into());
                };
                memory
            }
            resources::TAG => {
                let params = field(call, state, "items").await?;
                let image = Image::signature(call, params).await?;
                let Some(module) = pin!(self.definition(call, ctx, image)).await? else {
                    return Ok(invoke(
                        call,
                        ctx,
                        "CompileError",
                        HostArguments::None,
                        THROW_ERROR,
                        Js::Undefined,
                    )
                    .await?);
                };
                let tag @ Extern::Tag(_) = pin!(self.allocate_resource(module)).await? else {
                    return Err(Error::InvalidState.into());
                };
                tag
            }
            resources::EXCEPTION => {
                if arg(call, 0) == call.own_data(ctx, "jsTag").await? {
                    return Err(Error::Argument.into());
                }
                return pin!(self.payload(call, ctx, state, None)).await;
            }
            _ => return Err(Error::InvalidState.into()),
        };
        let (kind, i) = Wrapper::Export(ext).key();
        bind(call, ctx, receiver, kind, i).await?;
        Ok(NativeResult::Return(Js::Object(receiver)))
    }

    async fn new_table<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
    ) -> Result<TableAddr, Failure>
    where
        J: ExtensionHost,
    {
        let code = resources::code(call.own_data(state, "type").await?)?;
        let element = def::Element::parse(code)?;
        let bounds = resources::table_bounds(call, state).await?;
        let t = NativeType::constructor(element.code())?;
        let value = resources::initial(call, t).await?;
        // Reject invalid function references before retaining a module.
        // External values can require a new key; stage it only after
        // the definition lookup releases the native call.
        let mut image = Definition::Table { element, bounds }.into();
        let ready = if element.code() == def::FUNCREF {
            match values::encode(call, ctx, t, value).await {
                Err(Error::Argument) => {
                    image = Image::InvalidInitializer(bounds);
                    None
                }
                result => Some(result?),
            }
        } else {
            None
        };
        let module = pin!(self.definition(call, ctx, image))
            .await?
            .ok_or(Failure::Range)?;
        let input = if let Some(ready) = ready {
            values::Operand::ready(call, ready)
        } else {
            values::prepare(call, ctx, t, value).await?
        };
        let table = pin!(self.allocate_resource(module)).await?;
        let Extern::Table(addr) = table else {
            return Err(Error::InvalidState.into());
        };
        let table = bridge::bridge_table(&self.store, addr)?;
        let len = self.store.table_type(table)?.2;
        if len != 0 && !input.is_null() {
            let decoded = input.commit().await?;
            for j in 0..len {
                bridge::bridge_table_write(&mut self.store, table, TableWrite::Set(j), decoded)
                    .await?;
            }
        }
        Ok(addr)
    }

    async fn allocate_resource(&mut self, module: &'a Module<H>) -> Result<Extern, Failure> {
        if admit(&mut self.store, module)?.is_none() {
            return Err(Failure::Range);
        }
        let instance = pin!(self.store.instantiate(module, |_, _, _| None)).await?;
        Ok(self.store.export_at(instance, 0)?)
    }

    async fn global_input<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        t: NativeType,
        value: Js,
    ) -> Result<NativeResult, Failure>
    where
        J: ExtensionHost,
    {
        if let Some(action) = values::conversion(
            call,
            ctx,
            t,
            value,
            resources::GLOBAL_INPUT,
            Js::Object(state),
        )
        .await?
        {
            return Ok(action);
        }
        pin!(self.write_global(call, ctx, state, id, value)).await
    }

    async fn write_global<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        converted: Js,
    ) -> Result<NativeResult, Failure>
    where
        J: ExtensionHost,
    {
        if id == resources::GLOBAL_SET {
            let global = bridge::bridge_global(
                &self.store,
                GlobalAddr(resources::offset(call, state, "id").await?),
            )?;
            let (_, t) = native_global(&self.store, global)?;
            let input = values::prepare(call, ctx, t, converted).await?;
            input.set_global(&mut self.store, global).await?;
            return Ok(NativeResult::Return(Js::Undefined));
        }
        let t = resources::code(call.own_data(state, "type").await?)?;
        let mutable = resources::Flag::Mutable.read(call, state).await?;
        let native = NativeType::constructor(t)?;
        let ready = if values::deferred(native, converted) {
            None
        } else {
            Some(values::encode(call, ctx, native, converted).await?)
        };
        let Some(module) =
            pin!(self.definition(call, ctx, Definition::Global { ty: t, mutable }.into())).await?
        else {
            return Ok(invoke(
                call,
                ctx,
                "CompileError",
                HostArguments::None,
                THROW_ERROR,
                Js::Undefined,
            )
            .await?);
        };
        if admit(&mut self.store, module)?.is_none() {
            return Err(Failure::Range);
        }
        let input = if let Some(ready) = ready {
            values::Operand::ready(call, ready)
        } else {
            values::prepare(call, ctx, native, converted).await?
        };
        let global = input.new_global(&mut self.store, module).await?.address();
        let receiver = field(call, state, "receiver").await?;
        let (kind, i) = Wrapper::Export(Extern::Global(global)).key();
        bind(call, ctx, receiver, kind, i).await?;
        Ok(NativeResult::Return(Js::Object(receiver)))
    }

    async fn indexed<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        record: ObjectId,
        id: u32,
        index: u64,
    ) -> Result<NativeResult, Failure>
    where
        J: ExtensionHost,
    {
        let i = resources::offset(call, record, "id").await?;
        match id {
            resources::TABLE_GET => {
                let table = bridge::bridge_table(&self.store, TableAddr(i))?;
                let value = self
                    .store
                    .table_get(table, resources::position(index)?)?
                    .map_ref(willclimb::HostRef::raw);
                Ok(NativeResult::Return(
                    self.read(call, ctx, value, ctx).await?,
                ))
            }
            resources::TABLE_SET | resources::TABLE_GROW => {
                let table = bridge::bridge_table(&self.store, TableAddr(i))?;
                let (b, t) = native_table(&self.store, table)?;
                let raw = resources::initial(call, t).await?;
                let input = values::prepare(call, ctx, t, raw).await?;
                let op = match resources::position(index) {
                    Ok(slot) if id == resources::TABLE_SET => TableWrite::Set(slot),
                    Ok(delta) => TableWrite::Grow(delta),
                    Err(Failure::Range) => TableWrite::OutOfRange,
                    Err(error) => return Err(error),
                };
                let Some(outcome) = pin!(input.write_table(&mut self.store, table, op)).await?
                else {
                    return Ok(NativeResult::Return(Js::Undefined));
                };
                let previous = resources::growth(outcome)?;
                resources::output_size(call, previous, b.wide()).await
            }
            resources::MEMORY_GROW => {
                let index = resources::position(index)?;
                let mem = bridge::bridge_memory(&self.store, MemoryAddr(i))?;
                let wide = self.store.memory_type(mem)?.wide();
                resources::sync_record(&mut self.store, call, record, SyncDirection::Publish)
                    .await?;
                let previous = resources::growth(self.store.memory_grow(mem, index).await?)?;
                resources::sync_record(&mut self.store, call, record, SyncDirection::Refresh)
                    .await?;
                resources::output_size(call, previous, wide).await
            }
            resources::EXCEPTION_GET => {
                let tag = arg(call, 0);
                let (_, tag) = resources::slot(call, ctx, tag, TAG).await?;
                let exception = bridge::bridge_exception_at(&self.store, ExceptionId(i))?;
                if bridge::bridge_exception_tag(&self.store, exception)? != TagId(tag) {
                    return Err(Error::Argument.into());
                }
                let index = resources::position(index)?;
                let params =
                    Signature::exported(&self.store, SignatureAddr::Tag(TagId(tag)))?.parameters();
                if index >= params.arity() {
                    return Err(Failure::Range);
                }
                params.at(index)?.exposed()?;
                let selected = bridge::bridge_payload(&self.store, exception)?;
                let value = bridge::bridge_exception_value(&self.store, &selected, index)?;
                Ok(NativeResult::Return(
                    self.read(call, ctx, value, ctx).await?,
                ))
            }
            _ => Err(Error::InvalidState.into()),
        }
    }

    async fn payload<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        converted: Option<Js>,
    ) -> Result<NativeResult, Failure>
    where
        J: ExtensionHost,
    {
        let tag = TagId(resources::offset(call, state, "tag").await?);
        let payload = field(call, state, "items").await?;
        let target = SignatureAddr::Tag(tag);
        if bridge::bridge_signature(&self.store, target)?.params.len()
            != resources::offset(call, payload, "length").await?
        {
            return Err(Error::Argument.into());
        }
        let entry = Entry {
            ctx,
            realm: ctx,
            receiver: Js::Undefined,
            base: self.store.suspension_depth(),
        };
        let inputs = match pin!(Self::convert_sequence(
            (&mut self.catalog, &mut self.store),
            call,
            entry,
            target,
            Inputs::Payload(payload),
            Some(state),
            converted
        ))
        .await?
        {
            ControlFlow::Break(result) => return Ok(result),
            ControlFlow::Continue(rows) => rows,
        };
        let tag = bridge::bridge_tag(&self.store, tag)?;
        let id = bridge::bridge_exception(&mut self.store, tag, inputs)
            .await?
            .id();
        let receiver = field(call, state, "receiver").await?;
        let (kind, i) = Wrapper::Exception(id).key();
        bind(call, ctx, receiver, kind, i).await?;
        Ok(NativeResult::Return(Js::Object(receiver)))
    }

    async fn sync_memories<J>(
        &mut self,
        call: &mut NativeCall<'_, J>,
        ctx: ObjectId,
        direction: SyncDirection,
    ) -> Result<(), Error>
    where
        J: ExtensionHost,
    {
        pin!(resources::sync_memories(
            &mut self.store,
            call,
            ctx,
            direction
        ))
        .await
    }
}

// Retain the native address space until projecting a JavaScript cache key.
#[derive(Clone, Copy)]
enum Wrapper {
    Export(Extern),
    Struct(usize),
    Array(usize),
    Exception(ExceptionId),
}

impl Wrapper {
    const fn key(self) -> (u8, usize) {
        match self {
            Self::Export(Extern::Func(addr)) => (FUNC, addr.0),
            Self::Export(Extern::Table(addr)) => (TABLE, addr.0),
            Self::Export(Extern::Memory(addr)) => (MEMORY, addr.0),
            Self::Export(Extern::Global(addr)) => (GLOBAL, addr.0),
            Self::Export(Extern::Tag(addr)) => (TAG, addr.0),
            Self::Struct(id) => (STRUCT, id),
            Self::Array(id) => (ARRAY, id),
            Self::Exception(addr) => (EXCEPTION, addr.0),
        }
    }
}

fn admit<'s, 'a, H>(
    store: &'s mut Store<'a, H>,
    module: &'a Module<H>,
) -> Result<Option<willclimb::Admission<'s, 'a, H>>, Error>
where
    H: Modules,
{
    match store.admit(module) {
        Ok(admission) => Ok(Some(admission)),
        Err(Error::Limit(_) | Error::Overflow) => Ok(None),
        Err(
            error @ (Error::Allocation
            | Error::Argument
            | Error::Cancelled
            | Error::Exception(_)
            | Error::Exhaustion
            | Error::Host(_)
            | Error::InvalidState
            | Error::Pump(_)
            | Error::Trap(_)
            | Error::Unlinkable),
        ) => Err(error),
    }
}

/// Install only in a pristine realm. Guest code never sees the raw service
/// and cannot replace the intrinsics used to install the bindings.
pub async fn realm<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    service: ExtensionId,
) -> Result<Realm<'h, J>, js::ExecutionError<J::Error>>
where
    J: Runtime + js::ImportHost,
{
    setup(host, policy, HostBinding::Function { arity: 1, service }).await
}

/// Install a bridge with a host-selected identity. On resume, grant this
/// key through `Realm::restore_with_functions` only for the authenticated
/// pair and the service attached to its restored Wasm store. Pass that
/// same service to [`RevokedBridge::trusted_rebind`].
pub async fn realm_with_key<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    service: ExtensionId,
    key: js::HostFunctionKey,
) -> Result<Realm<'h, J>, js::ExecutionError<J::Error>>
where
    J: Runtime + js::ImportHost,
{
    setup(
        host,
        policy,
        HostBinding::KeyedFunction {
            arity: 1,
            service,
            key,
        },
    )
    .await
}

async fn setup<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    binding: HostBinding,
) -> Result<Realm<'h, J>, js::ExecutionError<J::Error>>
where
    J: Runtime + js::ImportHost,
{
    let realm = Realm::new(host, policy);
    pin!(realm.install_extension("WebAssembly", binding)).await?;
    Ok(realm)
}

fn work_units(n: usize) -> Result<u64, Error> {
    u64::try_from(n).map_err(|_| Error::Overflow)
}

/// Both local and foreign wrappers expose the same trap, without consulting
/// any guest property or translating exceptions thrown by imports.
const fn runtime_message(error: Error) -> Result<&'static str, Error> {
    if let Error::Exhaustion = error {
        return Ok("WebAssembly call stack exhausted");
    }
    let Error::Trap(trap) = error else {
        return Err(error);
    };
    Ok(match trap {
        Trap::DivideByZero => "integer divide by zero",
        Trap::IntegerOverflow => "integer overflow",
        Trap::InvalidConversion => "invalid conversion to integer",
        Trap::Unreachable => "unreachable instruction",
        Trap::Null => "null reference",
        Trap::MemoryBounds => "out of bounds memory access",
        Trap::UnalignedAtomic => "unaligned atomic access",
        Trap::BlockingWait => "blocking wait is not allowed",
        Trap::TableBounds => "out of bounds table access",
        Trap::ArrayBounds => "out of bounds array access",
        Trap::TypeMismatch => "reference type mismatch",
        Trap::CastFailure => "reference cast failed",
        Trap::InvalidState => return Err(Error::InvalidState),
    })
}

const fn terminal(error: &Error) -> bool {
    match error {
        Error::Argument
        | Error::Unlinkable
        | Error::Trap(_)
        | Error::Exception(_)
        | Error::Exhaustion => false,
        Error::Allocation
        | Error::Overflow
        | Error::Limit(_)
        | Error::Pump(_)
        | Error::Cancelled
        | Error::InvalidState
        | Error::Host(_) => true,
    }
}
