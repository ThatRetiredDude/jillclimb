//! Opt-in JavaScript bindings for one realm and one WebAssembly store.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::size_of;
use core::pin::pin;

use climb_float::SINGLE;
use jillclimb::{
    self as js, ErrorKind, ExtensionHost, ExtensionId, HostArguments, HostBinding, HostCall,
    HostResult, HostResume, ObjectId, Realm, Runtime, Value as Js,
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
    Decoded, MAX_SAFE_INTEGER, MODULE_BRAND, Tag, arg, at, invoke, number, output_fault, ty,
};
use jillclimb_extension_options as options;
use jillclimb_extension_resources::{self as resources, Failure, Image};
use jillclimb_extension_setup as setup;
use jillclimb_extension_strings as strings;
use jillclimb_extension_values::{
    self as values, ARRAY, STRUCT, bind, cached, field, get, length, ordinal, put, slot,
};
use willclimb::module::{HeapType, ValType};
use willclimb::{
    Buffer, Error, Extern, Instance, Limits, Module, Operand, ParseError, Policy, Reference,
    Resource, SnapshotReader, SnapshotWriter, Step, Store, SyncDirection, Trap, Value,
};

pub use jillclimb_extension_snapshot::{
    Checkpoint, Modules, RestoreCatalog, RestoreModules, SNAPSHOT_VERSION,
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

/// Restored Wasm state without authority to dispatch or publish a snapshot.
pub struct PendingBridge<'a, H: Modules> {
    bridge: Bridge<'a, H>,
    binding: js::HandleId,
}

impl<'a, H: Modules> PendingBridge<'a, H> {
    /// Connect the restored native methods before guest execution. Authenticate
    /// both headers and both streams as one capture. For keyed bridges, the
    /// JS resolver must already have granted this service. Otherwise this
    /// call grants access to all aliases. On failure discard both halves.
    pub fn trusted_rebind<J>(
        mut self,
        realm: &Realm<'_, J>,
        service: ExtensionId,
    ) -> Result<Bridge<'a, H>, js::ExecutionError<J::Error>>
    where
        J: Runtime,
    {
        realm.trusted_rebind_extension(self.binding, service)?;
        self.bridge.bound = Some(self.binding);
        Ok(self.bridge)
    }
}

/// One service grant per realm. Handles are local, never transferable.
/// The host must keep exclusive ownership across refill waits.
pub struct Bridge<'a, H: Modules> {
    host: &'a H,
    limits: Limits,
    modules: H::Buffer<&'a Module<H>>,
    store: Store<'a, H>,
    inputs: H::Buffer<Value>,
    capacity: usize,
    bound: Option<js::HandleId>,
}

impl<'a, H: Modules> Bridge<'a, H> {
    pub fn new(host: &'a H, policy: Policy, limits: Limits) -> Self {
        Self {
            host,
            limits,
            modules: host.buffer(),
            store: Store::new(host, policy),
            inputs: host.buffer(),
            capacity: 0,
            bound: None,
        }
    }

    /// Metered work and live bytes after entry into a defined Wasm function.
    pub fn usage(&self) -> Option<(usize, usize)> {
        self.store
            .entered_guest()
            .then_some((self.store.spent(), self.store.live()))
    }

    /// Take this snapshot and the JS realm snapshot between executions.
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, SnapshotError> {
        jillclimb_extension_snapshot::save(
            &self.store,
            self.modules.as_ref(),
            self.bound.ok_or(Error::InvalidState)?,
            self.capacity,
            self.limits,
            writer,
        )
    }

    /// Restore code and instance state without running any start function.
    /// Authenticate the paired snapshots before restoring either. Restore the
    /// JS realm separately and use [`PendingBridge::trusted_rebind`] to reconnect it.
    pub async fn restore(
        catalog: &'a mut RestoreCatalog<'_, H>,
        policy: Policy,
        limits: Limits,
        saved: &Checkpoint,
        reader: &mut impl SnapshotReader,
    ) -> Result<PendingBridge<'a, H>, SnapshotError>
    where
        H: RestoreModules,
    {
        let state = pin!(jillclimb_extension_snapshot::restore(
            catalog, policy, limits, saved, reader
        ))
        .await?;
        let bridge = Self {
            host: state.host,
            limits: state.limits,
            modules: state.modules,
            store: state.store,
            inputs: state.inputs,
            capacity: saved.capacity,
            bound: None,
        };
        Ok(PendingBridge {
            bridge,
            binding: saved.binding,
        })
    }

    pub async fn dispatch<J>(&mut self, mut call: HostCall<'_, J>) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        let binding = call.binding().ok_or(Error::InvalidState)?;
        // The initial call is private. Public methods carry their own
        // immutable ID and must resolve to this exact grant.
        let Some(id) = call.method_id() else {
            if self.bound.is_some() || !call.arguments().is_empty() {
                return Err(Error::InvalidState);
            }
            let api = pin!(self.install(&mut call)).await?;
            self.bound = Some(
                call.retain(Js::Object(binding))
                    .map_err(|_| Error::InvalidState)?
                    .persist()
                    .map_err(|_| Error::InvalidState)?,
            );
            return Ok(HostResult::Return(Js::Object(api)));
        };
        let handle = self.bound.ok_or(Error::InvalidState)?;
        if call.resolve(handle).map_err(|_| Error::InvalidState)? != Js::Object(binding) {
            return Err(Error::InvalidState);
        }
        self.store.charge(1, 0).await?;
        if let Some((resume, Ok(error) | Err(error))) = call.resumed()
            && resume.step == THROW_ERROR
        {
            return Ok(HostResult::Throw(error));
        }
        let ctx = call.context().ok_or(Error::InvalidState)?;
        let result = match id {
            interface::FIRST..=interface::LAST => pin!(interface::dispatch(&mut call))
                .await
                .map_err(output_fault),
            namespace::FIRST..=namespace::LAST => pin!(namespace::dispatch(&mut call))
                .await
                .map_err(output_fault),
            module::FIRST..=module::LAST => pin!(self.module_method(&mut call)).await,
            options::FIRST..=options::LAST => pin!(options::dispatch(&mut call))
                .await
                .map_err(output_fault),
            execution::FIRST..=execution::LAST => pin!(self.execution(&mut call, ctx, id)).await,
            resources::FIRST..=resources::LAST => pin!(self.resources(&mut call, ctx, id)).await,
            values::DENY => Ok(HostResult::Return(Js::Boolean(false))),
            items::ID => pin!(items::dispatch(&mut call, ctx)).await,
            strings::FIRST..=strings::LAST => {
                pin!(strings::dispatch(&mut self.store, &mut call, ctx, id)).await
            }
            _ => Err(Error::InvalidState),
        };
        let (name, message) = match result {
            Err(Error::Argument) => return Ok(HostResult::Error(js::ErrorKind::Type)),
            Err(Error::Trap(willclimb::Trap::TableBounds))
                if (resources::FIRST..=resources::LAST).contains(&id) =>
            {
                return Ok(HostResult::Error(js::ErrorKind::Range));
            }
            Err(Error::Unlinkable) => ("LinkError", "incompatible WebAssembly import"),
            Err(Error::Trap(_) | Error::Exhaustion) => ("RuntimeError", "WebAssembly trap"),
            other => return other,
        };
        let root = if id == execution::FUNCTION {
            field(&mut call, ctx, "ctx").await?
        } else {
            ctx
        };
        let message = Js::String(call.intern_str(message).await.map_err(output_fault)?);
        invoke(
            &mut call,
            root,
            name,
            js::HostArguments::One(message),
            THROW_ERROR,
            Js::Undefined,
        )
        .await
        .map_err(output_fault)
    }

    async fn install<J>(&mut self, call: &mut HostCall<'_, J>) -> Result<ObjectId, Error>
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
    async fn wrap<J>(
        &self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        kind: u8,
        id: usize,
        realm: ObjectId,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        if let Some(object) = cached(call, ctx, kind, id).await? {
            return Ok(object);
        }
        let object = match kind {
            FUNC => {
                pin!(execution::exported_function(
                    &self.store,
                    call,
                    ctx,
                    id,
                    realm
                ))
                .await?
            }
            STRUCT | ARRAY => {
                let target = call.object(None).await.map_err(output_fault)?;
                call.freeze(target).await.map_err(output_fault)?;
                let handler = field(call, ctx, "opaque").await?;
                call.proxy(target, handler).await.map_err(output_fault)?
            }
            EXCEPTION if realm != ctx => {
                let base = field(call, realm, "objectPrototype").await?;
                let proto = interface::fallback(call, ctx, base, EXCEPTION)
                    .await
                    .map_err(output_fault)?;
                call.object_in(realm, Some(proto))
                    .await
                    .map_err(output_fault)?
            }
            _ => {
                let name = match kind {
                    TABLE => "Table",
                    MEMORY => "Memory",
                    GLOBAL => "Global",
                    TAG => "Tag",
                    EXCEPTION => "Exception",
                    _ => return Err(Error::InvalidState),
                };
                let ctor = field(call, ctx, name).await?;
                let proto = field(call, ctor, "prototype").await?;
                call.object(Some(proto)).await.map_err(output_fault)?
            }
        };
        bind(call, ctx, object, kind, id).await?;
        Ok(object)
    }

    async fn exception<J>(
        &self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        id: usize,
        realm: ObjectId,
    ) -> Result<Js, Error>
    where
        J: ExtensionHost,
    {
        let tag = get(call, ctx, "jsTag").await?;
        let record = slot(call, ctx, tag).await?.ok_or(Error::InvalidState)?;
        let expected = Extern::Tag(at(&[get(call, record, "id").await?], 0)?);
        let (actual, payload) = self.store.exception_payload(id)?;
        if actual == expected {
            let v = *payload.first().ok_or(Error::InvalidState)?;
            return pin!(self.read(call, ctx, v, realm)).await;
        }
        Ok(Js::Object(
            pin!(self.wrap(call, ctx, EXCEPTION, id, realm)).await?,
        ))
    }

    async fn value(&mut self, decoded: Decoded) -> Result<Value, Error> {
        match decoded {
            Decoded::Value(v) => Ok(v),
            Decoded::Wrap(r) => Ok(Value::Ref(self.store.wrap_extern(r).await?)),
        }
    }

    async fn read<J>(
        &self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        v: Value,
        realm: ObjectId,
    ) -> Result<Js, Error>
    where
        J: ExtensionHost,
    {
        let reference = match v {
            Value::I32(n) => return Ok(Js::Number(f64::from(n))),
            Value::F32(bits) => return Ok(Js::Number(SINGLE.decode(bits))),
            Value::F64(bits) => return Ok(Js::Number(f64::from_bits(bits))),
            Value::I64(n) => {
                return call
                    .bigint64(n.cast_unsigned(), true)
                    .await
                    .map_err(output_fault);
            }
            Value::V128(_) => return Err(Error::Argument),
            Value::Ref(Reference::InternalExtern(i)) => self.store.internal_extern(i)?,
            Value::Ref(r) => r,
        };
        let (kind, id) = match reference {
            Reference::Null => return Ok(Js::Null),
            Reference::I31(n) => return Ok(Js::Number(f64::from((n << 1).cast_signed() >> 1))),
            Reference::Host(n) | Reference::Extern(n) => {
                let table = field(call, ctx, "externs").await?;
                if n >= length(call, table).await? {
                    return Err(Error::InvalidState);
                }
                return get(call, table, n).await;
            }
            Reference::Func(i) => (FUNC, i),
            Reference::Struct(i) => (STRUCT, i),
            Reference::Array(i) => (ARRAY, i),
            Reference::Exn(_) | Reference::InternalExtern(_) => return Err(Error::Argument),
        };
        Ok(Js::Object(
            pin!(self.wrap(call, ctx, kind, id, realm)).await?,
        ))
    }
    fn module(&self, id: usize) -> Result<&'a Module<H>, Error> {
        self.modules
            .as_ref()
            .get(id)
            .copied()
            .ok_or(Error::Argument)
    }

    async fn module_method<J>(&mut self, call: &mut HostCall<'_, J>) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        use module::Action;
        let action = pin!(module::dispatch(call)).await.map_err(output_fault)?;
        let (options, receiver) = match action {
            Action::Complete(result) => return Ok(result),
            Action::Reflect(id, op) => {
                let view = self.module(id)?.view();
                return Ok(HostResult::Return(
                    pin!(op.read(view, &mut self.store, call)).await?,
                ));
            }
            Action::Parse(flags, receiver) => (flags, receiver),
        };
        let Some(bytes) = call.bytes(0).map_err(|_| Error::InvalidState)? else {
            return Ok(HostResult::Error(js::ErrorKind::Type));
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
        let parsed = pin!(self.parse(&[bytes], mode, options.strings, namespace)).await?;
        let Some(receiver) = receiver else {
            return Ok(HostResult::Return(Js::Boolean(
                !options.duplicate && matches!(parsed, Parsed::Valid),
            )));
        };
        let Parsed::Module(id) = parsed else {
            return pin!(module::rejected(call, !matches!(parsed, Parsed::Invalid)))
                .await
                .map_err(output_fault);
        };
        let view = self.module(id)?.view();
        pin!(module::publish(
            call,
            &mut self.store,
            view,
            options,
            receiver,
            id
        ))
        .await
    }

    async fn parse(
        &mut self,
        parts: &[&[u8]],
        mode: ParseMode,
        strings: bool,
        namespace: Option<&[u16]>,
    ) -> Result<Parsed, Error> {
        let mut remaining = self.limits;
        let module = match pin!(self.store.parse_parts(parts, &mut remaining)).await? {
            Ok(m) => m,
            Err(ParseError::Invalid | ParseError::Malformed | ParseError::Disallowed) => {
                return Ok(Parsed::Invalid);
            }
            Err(ParseError::Limit) => return Err(Error::Limit(Resource::MemoryBytes)),
            Err(ParseError::Cancelled) => return Err(Error::Cancelled),
            Err(ParseError::Capacity) => return Err(Error::Overflow),
            Err(ParseError::Allocation) => return Err(Error::Allocation),
        };
        // Check options on the borrowed view while the parse result is
        // still local. Only a successful constructor needs a stable handle.
        if strings || namespace.is_some() {
            let view = module.view();
            for import in view.imports {
                let units = import.module.len.checked_add(1).ok_or(Error::Overflow)?;
                self.store.charge(work_units(units)?, 0).await?;
                if !jillclimb_extension_metadata::compatible(&view, import, strings, namespace)? {
                    return Ok(Parsed::InvalidBuiltin);
                }
            }
        }
        if matches!(mode, ParseMode::Validate) {
            return Ok(Parsed::Valid);
        }
        let retained = jillclimb_extension_snapshot::module_size::<H>(self.limits, remaining)?;
        let len = self.modules.as_ref().len();
        self.store.charge(work_units(len)?, retained).await?;
        self.modules
            .reserve(len.checked_add(1).ok_or(Error::Overflow)?)?;
        self.modules
            .push(self.host.retain(module.with_catalog_id(len))?)?;
        Ok(Parsed::Module(len))
    }

    /// Scratch belongs only to the current native entry. A continuation
    /// saves converted arguments on the guest heap before running guest code.
    async fn prepare_inputs(&mut self, n: usize) -> Result<(), Error> {
        let extra = n
            .saturating_sub(self.capacity)
            .checked_mul(size_of::<Value>())
            .ok_or(Error::Overflow)?;
        self.store.charge(work_units(n)?, extra).await?;
        self.inputs.truncate(0);
        if n > self.capacity {
            self.inputs.reserve(n)?;
            self.capacity = n;
        }
        Ok(())
    }

    async fn execution<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        context: ObjectId,
        id: u32,
    ) -> Result<HostResult, Error>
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
            if self.store.suspension_depth().checked_sub(1) != Some(entry.base) {
                return Err(Error::InvalidState);
            }
            let reply = pin!(self.continue_entry(call, entry, state, step, result)).await;
            if reply.as_ref().is_err_and(|e| !terminal(e))
                && self.store.suspension_depth() > entry.base
            {
                self.store.abandon_to(entry.base)?;
            }
            return reply;
        }
        let value = match result {
            Err(reason) => return Ok(HostResult::Throw(reason)),
            Ok(value) => value,
        };
        match step {
            execution::THROW => return Ok(HostResult::Throw(value)),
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
        let target = Extern::Func(execution::size(get(call, context, "id").await?)?);
        if step == execution::START {
            execution::check_signature(&mut self.store, target).await?;
        }
        let state = if let Js::Object(id) = state {
            Some(id)
        } else {
            None
        };
        let converted = (step == execution::PARAMETER).then_some(value);
        if let Some(next) =
            pin!(self.convert_sequence(call, entry, target, Inputs::Arguments, state, converted))
                .await?
        {
            return Ok(next);
        }
        self.sync_memories(call, ctx, SyncDirection::Publish)
            .await?;
        let step = pin!(self.store.begin_invoke(target, self.inputs.as_ref())).await;
        pin!(self.run(call, entry, step)).await
    }

    async fn instantiate<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        mut entry: Entry,
        step: u32,
        state: Js,
        value: Js,
    ) -> Result<HostResult, Error>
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
        let view = module.view();
        let (state, mut i) = if step == execution::PROTOTYPE {
            if self.store.begin_import_checks(module) != 0 && imports == Js::Undefined {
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
        if self.store.check_module(module).is_err() {
            return Ok(HostResult::Error(ErrorKind::Range));
        }
        let result = pin!(execution::link(
            &mut self.store,
            call,
            ctx,
            module,
            state,
            hidden
        ))
        .await;
        pin!(self.run(call, entry, result)).await
    }

    async fn finish_instance<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        entry: Entry,
        instance: Instance,
    ) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        let ctx = entry.ctx;
        let input = arg(call, 0);
        let m = slot(call, ctx, input).await?.ok_or(Error::InvalidState)?;
        let view = self
            .module(execution::size(get(call, m, "id").await?)?)?
            .view();
        let exports = call.object(None).await.map_err(output_fault)?;
        for (i, e) in (0..view.exports.len()).zip(view.exports) {
            let ext = self
                .store
                .export_at(instance, i)
                .ok_or(Error::InvalidState)?;
            let (kind, id) = match ext {
                Extern::Func(id) => (FUNC, id),
                Extern::Table(id) => (TABLE, id),
                Extern::Memory(id) => (MEMORY, id),
                Extern::Global(id) => (GLOBAL, id),
                Extern::Tag(id) => (TAG, id),
                Extern::Host(_) => return Err(Error::InvalidState),
            };
            let key = name(&view, &mut self.store, e.name).await?;
            let value = pin!(self.wrap(call, ctx, kind, id, ctx)).await?;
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
        Ok(HostResult::Return(entry.receiver))
    }

    async fn convert_payload<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        tag: Extern,
        payload: ObjectId,
        state: ObjectId,
        converted: Option<Js>,
    ) -> Result<Option<HostResult>, Error>
    where
        J: ExtensionHost,
    {
        let entry = Entry {
            ctx,
            realm: ctx,
            receiver: Js::Undefined,
            base: self.store.suspension_depth(),
        };
        pin!(self.convert_sequence(
            call,
            entry,
            tag,
            Inputs::Payload(payload),
            Some(state),
            converted
        ))
        .await
    }

    // Guest coercions can reenter and overwrite the native input buffer.
    // Keep just their results in the continuation. After the last coercion
    // rebuild the prefix once, without invoking any guest operation again.
    async fn convert_sequence<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        entry: Entry,
        target: Extern,
        source: Inputs,
        state: Option<ObjectId>,
        converted: Option<Js>,
    ) -> Result<Option<HostResult>, Error>
    where
        J: ExtensionHost,
    {
        let view = self.store.owner(target)?;
        let (params, results) = self.store.signature(target)?;
        let (types, step) = match source {
            Inputs::Arguments => (params, execution::PARAMETER),
            Inputs::Payload(_) => (params, resources::PAYLOAD),
            Inputs::Callback(_) => (results, execution::RESULT),
        };
        let mut i = if let Some(value) = converted {
            let state = state.ok_or(Error::InvalidState)?;
            let i = execution::size(get(call, state, "index").await?)?;
            put(call, state, ordinal(i)?, value).await?;
            i
        } else {
            self.prepare_inputs(types.len()).await?;
            0
        };
        let replay = converted.is_some();
        let mut converted = converted;
        while let Some(t) = types.get(i).copied() {
            let tag = ty(view, t)?;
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
                    let HostResult::Call { resume, .. } = &mut action else {
                        return Err(Error::InvalidState);
                    };
                    resume.state = Js::Object(state);
                    return Ok(Some(action));
                }
                v
            };
            let decoded = values::encode(call, entry.ctx, tag, value, None).await?;
            if let ValType::Ref(r) = t
                && matches!(r.heap, HeapType::Type(_))
                && value != Js::Null
            {
                let v = self.value(decoded).await?;
                let operand = if matches!(source, Inputs::Callback(_)) {
                    Operand::CallbackResult(i)
                } else {
                    Operand::Parameter(target, i)
                };
                self.store.check_operand(operand, v).await?;
            }
            if !replay {
                let value = self.value(decoded).await?;
                self.inputs.push(value)?;
            }
            i = i.checked_add(1).ok_or(Error::Overflow)?;
        }
        if replay {
            self.prepare_inputs(types.len()).await?;
            let state = state.ok_or(Error::InvalidState)?;
            for (i, t) in (0..types.len()).zip(types) {
                let key = ordinal(i)?;
                let v = if call.owns_index(state, key).await.map_err(output_fault)? {
                    get(call, state, key).await?
                } else {
                    execution::input(call, source, i).await?
                };
                let decoded = values::encode(call, entry.ctx, ty(view, *t)?, v, None).await?;
                let value = self.value(decoded).await?;
                self.inputs.push(value)?;
            }
        }
        Ok(None)
    }

    async fn run<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        entry: Entry,
        mut result: Result<Step, Error>,
    ) -> Result<HostResult, Error>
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
            self.sync_memories(call, ctx, SyncDirection::Refresh)
                .await?;
            let step = match result {
                Err(Error::Exception(id)) => {
                    let reason = pin!(self.exception(call, ctx, id, realm)).await?;
                    return Ok(HostResult::Throw(reason));
                }
                Err(Error::Trap(_) | Error::Exhaustion) if realm != ctx => {
                    let base = field(call, realm, "errorPrototype").await?;
                    let proto = interface::fallback(call, ctx, base, RUNTIME_ERROR)
                        .await
                        .map_err(output_fault)?;
                    let msg = Js::String(
                        call.intern_str("WebAssembly trap")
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
                    let v = match self.store.values()? {
                        [] => Js::Undefined,
                        [value] => {
                            let value = *value;
                            pin!(self.read(call, ctx, value, realm)).await?
                        }
                        _ => Js::Object(pin!(self.read_values(call, ctx, realm)).await?),
                    };
                    return Ok(HostResult::Return(v));
                }
                Step::Instance(instance) => {
                    return pin!(self.finish_instance(call, entry, instance)).await;
                }
                Step::Call { key, function } => {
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
                    let args = pin!(self.read_values(call, ctx, realm)).await?;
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
                Step::Notify {
                    memory,
                    address,
                    count,
                } => {
                    // A waitAsync registration can only cover the exposed prefix.
                    if let Some(wrapper) = cached(call, ctx, MEMORY, memory).await?
                        && let Some(r) = slot(call, ctx, Js::Object(wrapper)).await?
                        && let Js::Object(buffer) = get(call, r, "buffer").await?
                        && address < execution::size(get(call, r, "size").await?)?
                    {
                        let state = execution::suspension(call, entry).await?;
                        put(call, state, "limit", Js::Number(f64::from(count))).await?;
                        let ctor = field(call, ctx, "Int32Array").await?;
                        return Ok(HostResult::Call {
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
                    result = pin!(self.store.resume(Ok(&[Value::I32(0)]))).await;
                }
            }
        }
    }

    async fn read_values<J>(
        &self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        realm: ObjectId,
    ) -> Result<ObjectId, Error>
    where
        J: ExtensionHost,
    {
        let array = call.array_in(realm).await.map_err(output_fault)?;
        for i in 0..self.store.values()?.len() {
            let v = *self.store.values()?.get(i).ok_or(Error::InvalidState)?;
            let js = pin!(self.read(call, ctx, v, realm)).await?;
            call.push(array, js).await.map_err(output_fault)?;
        }
        Ok(array)
    }

    async fn continue_entry<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        entry: Entry,
        state: ObjectId,
        step: u32,
        result: Result<Js, Js>,
    ) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        let ctx = entry.ctx;
        let mut thrown = None;
        if matches!(step, execution::NOTIFY_VIEW | execution::NOTIFIED) {
            let value = match result {
                Ok(value) => value,
                Err(reason) => {
                    self.store.abandon_to(entry.base)?;
                    return Ok(HostResult::Throw(reason));
                }
            };
            if step == execution::NOTIFY_VIEW {
                let limit = get(call, state, "limit").await?;
                return execution::request(
                    call,
                    ctx,
                    "notify",
                    HostArguments::Three([value, Js::Number(0.0), limit]),
                    execution::NOTIFIED,
                    Js::Object(state),
                )
                .await;
            }
            self.prepare_inputs(1).await?;
            self.inputs
                .push(Value::I32(ordinal(execution::size(value)?)?.cast_signed()))?;
        } else {
            let record = field(call, state, "callback").await?;
            let realm = field(call, record, "realm").await?;
            match result {
                Err(reason) => thrown = Some(reason),
                Ok(value) if step == execution::CALLBACK_ERROR => thrown = Some(value),
                Ok(value) => {
                    let target = self.store.pending_call()?;
                    let n = self.store.signature(target)?.1.len();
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
                    let converted_result = pin!(self.convert_sequence(
                        call,
                        Entry { realm, ..entry },
                        target,
                        Inputs::Callback(inputs),
                        Some(state),
                        converted
                    ))
                    .await;
                    match converted_result {
                        Ok(Some(next)) => return Ok(next),
                        Ok(None) => {}
                        Err(Error::Argument) => {
                            return execution::callback_error(call, realm, state).await;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        self.sync_memories(call, ctx, SyncDirection::Publish)
            .await?;
        let reply = if let Some(value) = thrown {
            let record = field(call, state, "callback").await?;
            if get(call, record, "builtin").await? == Js::Boolean(true) {
                Err(Error::Trap(Trap::Unreachable))
            } else {
                Err(Error::Exception(pin!(self.thrown(call, ctx, value)).await?))
            }
        } else {
            Ok(self.inputs.as_ref())
        };
        let result = pin!(self.store.resume(reply)).await;
        pin!(self.run(call, entry, result)).await
    }

    async fn thrown<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        value: Js,
    ) -> Result<usize, Error>
    where
        J: ExtensionHost,
    {
        if let Some(r) = slot(call, ctx, value).await?
            && get(call, r, "kind").await? == execution::brand(EXCEPTION)
        {
            return execution::size(get(call, r, "id").await?);
        }
        let tag = get(call, ctx, "jsTag").await?;
        let r = slot(call, ctx, tag).await?.ok_or(Error::InvalidState)?;
        let id = execution::size(get(call, r, "id").await?)?;
        let arg = self
            .value(values::encode(call, ctx, Tag::EXTERN.0, value, None).await?)
            .await?;
        self.store.exception(Extern::Tag(id), &[arg]).await
    }

    async fn resources<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        id: u32,
    ) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        use resources::Action;
        let action = pin!(resources::dispatch(&mut self.store, call, ctx, id)).await;
        let result = match action {
            Err(err) => Err(err),
            Ok(action) => match action {
                Action::Complete(result) => Ok(result),
                Action::Read(v) => Ok(HostResult::Return(self.read(call, ctx, v, ctx).await?)),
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
            Err(Failure::Range) => Ok(HostResult::Error(ErrorKind::Range)),
        }
    }

    async fn new_resource<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        receiver: ObjectId,
    ) -> Result<HostResult, Failure>
    where
        J: ExtensionHost,
    {
        let (kind, i) = match id {
            resources::GLOBAL => {
                let t = u16::from(resources::code(call.own_data(state, "type").await?)?);
                let value = resources::initial(call, t).await?;
                return self.global_input(call, ctx, state, id, t, value).await;
            }
            resources::TABLE => {
                let element = resources::code(call.own_data(state, "type").await?)?;
                let bounds = resources::bounds(call, state).await?;
                let module =
                    pin!(self.definition(call, ctx, Definition::Table { element, bounds }.into()))
                        .await?
                        .ok_or(Failure::Range)?;
                let t = u16::from(element);
                let value = resources::initial(call, t).await?;
                let decoded = values::encode(call, ctx, t, value, None).await?;
                let table = pin!(self.allocate_resource(module)).await?;
                let Extern::Table(i) = table else {
                    return Err(Error::InvalidState.into());
                };
                let value = self.value(decoded).await?;
                if !matches!(value, Value::Ref(Reference::Null)) {
                    for j in 0..self.store.table_type(table)?.2 {
                        self.store.table_set(table, j, value).await?;
                    }
                }
                (TABLE, i)
            }
            resources::MEMORY => {
                let bounds = resources::bounds(call, state).await?;
                let module = pin!(self.definition(call, ctx, Definition::Memory(bounds).into()))
                    .await?
                    .ok_or(Failure::Range)?;
                let Extern::Memory(i) = pin!(self.allocate_resource(module)).await? else {
                    return Err(Error::InvalidState.into());
                };
                (MEMORY, i)
            }
            resources::TAG => {
                let params = field(call, state, "items").await?;
                let count = resources::offset(call, params, "length").await?;
                let bytes = resources::buffer(call, count, false).await?;
                for i in 0..count {
                    let t = resources::code(call.own_data(params, ordinal(i)?).await?)?;
                    *call
                        .bytes_mut_by_id(bytes)
                        .map_err(|_| Error::InvalidState)?
                        .and_then(|b| b.get_mut(i))
                        .ok_or(Error::InvalidState)? = t;
                }
                let Some(module) =
                    pin!(self.definition(call, ctx, Image::Signature(bytes))).await?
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
                let Extern::Tag(i) = pin!(self.allocate_resource(module)).await? else {
                    return Err(Error::InvalidState.into());
                };
                (TAG, i)
            }
            resources::EXCEPTION => {
                if arg(call, 0) == call.own_data(ctx, "jsTag").await? {
                    return Err(Error::Argument.into());
                }
                return pin!(self.payload(call, ctx, state, None)).await;
            }
            _ => return Err(Error::InvalidState.into()),
        };
        bind(call, ctx, receiver, kind, i).await?;
        Ok(HostResult::Return(Js::Object(receiver)))
    }

    async fn allocate_resource(&mut self, module: &'a Module<H>) -> Result<Extern, Failure> {
        self.store
            .check_module(module)
            .map_err(|_| Failure::Range)?;
        let instance = pin!(self.store.instantiate(module, |_, _, _| None)).await?;
        self.store
            .export_at(instance, 0)
            .ok_or_else(|| Error::InvalidState.into())
    }

    async fn js_tag<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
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
        let Some(Extern::Tag(i)) = self.store.export_at(instance, 0) else {
            return Err(Error::InvalidState);
        };
        self.wrap(call, ctx, TAG, i, ctx).await
    }

    /// Store only synthetic module IDs in this private cache. A hit must
    /// match the complete binary, including every tag parameter.
    async fn definition<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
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
            self.store.charge(work_units(bytes.len())?, 0).await?;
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
            let bytes = module.view().bytes;
            if bytes.len() == total {
                self.store.charge(work_units(total)?, 0).await?;
                let parts = image.get(call)?.binary(&mut section)?;
                if parts
                    .into_iter()
                    .try_fold(bytes, |b, p| b.strip_prefix(p))
                    .is_some()
                {
                    return Ok(Some(module));
                }
            }
            key = key.wrapping_add(1);
            if key == first {
                return Err(Error::Overflow);
            }
        }
        let parts = image.get(call)?.binary(&mut section)?;
        let Parsed::Module(id) = pin!(self.parse(&parts, ParseMode::Retain, false, None)).await?
        else {
            return Ok(None);
        };
        put(call, cache, key, Js::Number(number(id)?)).await?;
        self.module(id).map(Some)
    }

    async fn global_input<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        t: u16,
        value: Js,
    ) -> Result<HostResult, Failure>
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
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        id: u32,
        converted: Js,
    ) -> Result<HostResult, Failure>
    where
        J: ExtensionHost,
    {
        if id == resources::GLOBAL_SET {
            let global = Extern::Global(resources::offset(call, state, "id").await?);
            let info = self.store.global_type(global)?;
            let t = ty(self.store.owner(global)?, info.ty)?;
            let value = self
                .value(values::encode(call, ctx, t, converted, None).await?)
                .await?;
            self.store.global_set(global, value).await?;
            return Ok(HostResult::Return(Js::Undefined));
        }
        let t = resources::code(call.own_data(state, "type").await?)?;
        let mutable = call.own_data(state, "mutable").await? == Js::Boolean(true);
        let value = values::encode(call, ctx, u16::from(t), converted, None).await?;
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
        let value = self.value(value).await?;
        self.store
            .check_module(module)
            .map_err(|_| Failure::Range)?;
        let Extern::Global(i) = self.store.new_global(module, value).await? else {
            return Err(Error::InvalidState.into());
        };
        let receiver = field(call, state, "receiver").await?;
        bind(call, ctx, receiver, GLOBAL, i).await?;
        Ok(HostResult::Return(Js::Object(receiver)))
    }

    async fn indexed<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        record: ObjectId,
        id: u32,
        index: u64,
    ) -> Result<HostResult, Failure>
    where
        J: ExtensionHost,
    {
        let i = resources::offset(call, record, "id").await?;
        match id {
            resources::TABLE_GET => {
                let value = self
                    .store
                    .table_get(Extern::Table(i), resources::position(index)?)?;
                Ok(HostResult::Return(self.read(call, ctx, value, ctx).await?))
            }
            resources::TABLE_SET | resources::TABLE_GROW => {
                let table = Extern::Table(i);
                let (r, b, _) = self.store.table_type(table)?;
                let t = ty(self.store.owner(table)?, ValType::Ref(r))?;
                let raw = resources::initial(call, t).await?;
                let value = self
                    .value(values::encode(call, ctx, t, raw, None).await?)
                    .await?;
                // Type checking takes precedence over an out-of-bounds index.
                if index > MAX_SAFE_INTEGER {
                    self.store
                        .check_operand(Operand::TableElement(table), value)
                        .await?;
                    return Err(Failure::Range);
                }
                let index = resources::position(index)?;
                if id == resources::TABLE_SET {
                    self.store.table_set(table, index, value).await?;
                    return Ok(HostResult::Return(Js::Undefined));
                }
                let previous =
                    resources::growth(self.store.table_grow(table, index, value).await?)?;
                resources::output_size(call, previous, b.wide).await
            }
            resources::MEMORY_GROW => {
                let index = resources::position(index)?;
                let mem = Extern::Memory(i);
                let wide = self.store.memory_type(mem)?.wide;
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
                let (target, payload) = self.store.exception_payload(i)?;
                if target != Extern::Tag(tag) {
                    return Err(Error::Argument.into());
                }
                let index = resources::position(index)?;
                let value = *payload.get(index).ok_or(Failure::Range)?;
                let param = self
                    .store
                    .signature(target)?
                    .0
                    .get(index)
                    .ok_or(Error::InvalidState)?;
                values::exposed(ty(self.store.owner(target)?, *param)?)?;
                Ok(HostResult::Return(self.read(call, ctx, value, ctx).await?))
            }
            _ => Err(Error::InvalidState.into()),
        }
    }

    async fn payload<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
        ctx: ObjectId,
        state: ObjectId,
        converted: Option<Js>,
    ) -> Result<HostResult, Failure>
    where
        J: ExtensionHost,
    {
        let tag = Extern::Tag(resources::offset(call, state, "tag").await?);
        let payload = field(call, state, "items").await?;
        if self.store.signature(tag)?.0.len() != resources::offset(call, payload, "length").await? {
            return Err(Error::Argument.into());
        }
        if let Some(action) =
            pin!(self.convert_payload(call, ctx, tag, payload, state, converted)).await?
        {
            return Ok(action);
        }
        let id = self.store.exception(tag, self.inputs.as_ref()).await?;
        let receiver = field(call, state, "receiver").await?;
        bind(call, ctx, receiver, EXCEPTION, id).await?;
        Ok(HostResult::Return(Js::Object(receiver)))
    }

    async fn sync_memories<J>(
        &mut self,
        call: &mut HostCall<'_, J>,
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

#[derive(Clone, Copy)]
enum ParseMode {
    Validate,
    Retain,
}

enum Parsed {
    Valid,
    Invalid,
    InvalidBuiltin,
    Module(usize),
}

/// Install only in a pristine realm. Guest code never sees the raw service
/// and cannot replace the intrinsics used to install the bindings.
pub async fn realm<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    service: ExtensionId,
) -> Result<Realm<'h, J>, js::ExecutionError<J::Error>>
where
    J: Runtime,
{
    setup(host, policy, HostBinding::Function { arity: 1, service }).await
}

/// Install a bridge with a host-selected identity. On resume, grant this
/// key through `Realm::restore_with_functions` only for the authenticated
/// pair and the service attached to its restored Wasm store. Pass that
/// same service to [`PendingBridge::trusted_rebind`].
pub async fn realm_with_key<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    service: ExtensionId,
    key: js::HostFunctionKey,
) -> Result<Realm<'h, J>, js::ExecutionError<J::Error>>
where
    J: Runtime,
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
    J: Runtime,
{
    let realm = Realm::new(host, policy);
    pin!(realm.install_extension("WebAssembly", binding)).await?;
    Ok(realm)
}

fn work_units(n: usize) -> Result<u64, Error> {
    u64::try_from(n).map_err(|_| Error::Overflow)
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
