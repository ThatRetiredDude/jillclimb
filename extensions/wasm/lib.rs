//! Opt-in JavaScript bindings for one realm and one WebAssembly store.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::size_of;
use core::pin::pin;

use jillclimb::{
    self as js, ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, Realm, Runtime,
    Value as Js,
};
use jillclimb_extension_metadata::{Query, Reply, TAG};
use jillclimb_extension_operands::{
    Decoded, Field, OPERAND_WORDS, TypeUse, address, at, bind, grown, integer, number, pack,
    signature, ty, unpack,
};
use willclimb::module::{Item, ValType};
use willclimb::{
    Buffer, Error, Extern, Limits, Module, Operand, ParseError, Policy, Reference, Resource,
    SnapshotReader, SnapshotWriter, Step, Store, Value,
};

pub use jillclimb_extension_snapshot::{Checkpoint, Modules, SNAPSHOT_VERSION};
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

const API: &str = include_str!("api.js");
const NOTIFY_MEMORY: usize = 0;
const NOTIFY_OFFSET: usize = 1;
const NOTIFY_LIMIT: usize = 2;
const SHARED_MEMORY_BIT: u32 = 1;
const WIDE_MEMORY_BIT: u32 = 2;
const PAGE_SHIFT: u32 = willclimb::module::PAGE_BYTES.trailing_zeros();

#[derive(Debug)]
pub enum SetupError<E> {
    Compile(js::CompileError<E>),
    Execute(js::ExecutionError<E>),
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
    instance: Option<usize>,
    exception: Option<usize>,
    slot: Slot,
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
            instance: None,
            exception: None,
            slot: Slot::Stack,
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
    /// JS realm separately and use [`Checkpoint::trusted_rebind`] to reconnect it.
    pub async fn restore(
        host: &'a H,
        policy: Policy,
        limits: Limits,
        saved: &Checkpoint,
        reader: &mut impl SnapshotReader,
    ) -> Result<Self, SnapshotError> {
        let state = pin!(jillclimb_extension_snapshot::restore(
            host, policy, limits, saved, reader
        ))
        .await?;
        let mut inputs = host.buffer();
        inputs.reserve(saved.capacity).map_err(Error::from)?;
        Ok(Self {
            host,
            limits: state.limits,
            modules: state.modules,
            store: state.store,
            inputs,
            capacity: saved.capacity,
            instance: None,
            exception: None,
            slot: Slot::Stack,
            bound: Some(saved.binding),
        })
    }

    pub async fn dispatch<J>(&mut self, mut call: HostCall<'_, J>) -> Result<HostResult, Error>
    where
        J: ExtensionHost,
    {
        let request = Request::decode(at(call.arguments(), 0)?);
        if !matches!(request, Request::Bind) {
            if self.bound.is_none() {
                return Err(Error::InvalidState);
            }
            self.store.charge(1, 0).await?;
        }
        let op = match request {
            Request::Bind => {
                if self.bound.is_some() {
                    return Err(Error::InvalidState);
                }
                let Some(&Js::Object(binding)) = call.arguments().get(1) else {
                    return Err(Error::InvalidState);
                };
                self.bound = Some(
                    call.retain(Js::Object(binding))
                        .map_err(|_| Error::InvalidState)?
                        .persist()
                        .map_err(|_| Error::InvalidState)?,
                );
                return Ok(HostResult::Return(Js::Number(Status::Success.code())));
            }
            Request::CallbackIntrinsic => {
                let intrinsic = callback_intrinsic(at(call.arguments(), 2)?)?;
                let id = call
                    .associated_intrinsic(1, intrinsic)
                    .map_err(|_| Error::InvalidState)?
                    .ok_or(Error::InvalidState)?;
                return Ok(HostResult::Return(Js::Object(id)));
            }
            Request::FunctionIntrinsic(intrinsic) => {
                let Some(&Js::Object(function)) = call.arguments().get(1) else {
                    return Err(Error::Argument);
                };
                return Ok(HostResult::FunctionIntrinsic {
                    function,
                    intrinsic,
                });
            }
            Request::AliasShared => {
                let m = Extern::Memory(at(call.arguments(), 3)?);
                let previous = matches!(call.arguments().get(1), Some(Js::Object(_))).then_some(1);
                let id = previous
                    .map(|i| call.mirror_id(i))
                    .transpose()
                    .map_err(|_| Error::Argument)?;
                let len = call
                    .bytes(2)
                    .map_err(|_| Error::InvalidState)?
                    .ok_or(Error::Argument)?
                    .len();
                let owner = self.store.check_memory_alias(m, id, len)?;
                let previous = previous.map(|i| js::SharedPrefix::Mirror(i, owner));
                return Ok(HostResult::AliasLocalShared { previous, next: 2 });
            }
            Request::Detach => {
                let m = Extern::Memory(at(call.arguments(), 2)?);
                let id = call.mirror_id(1).map_err(|_| Error::Argument)?;
                self.store.detach_memory_mirror(m, id, |memory| {
                    call.release_mirror(1, memory)
                        .map_err(|_| Error::InvalidState)
                })?;
                return Ok(HostResult::DetachArrayBuffer {
                    buffer: *call.arguments().get(1).ok_or(Error::Argument)?,
                    key: None,
                });
            }
            Request::Unknown => {
                return Ok(HostResult::Return(Js::Number(
                    Status::InvalidArgument.code(),
                )));
            }
            Request::Command(command) => command,
        };
        let result = pin!(self.command(op, &mut call)).await;
        let n = match result {
            Ok(n) => n,
            Err(Error::Unlinkable) => Status::LinkError.code(),
            Err(Error::Trap(_)) if op.is_table_access() => Status::OutOfBounds.code(),
            Err(Error::Trap(_) | Error::Exhaustion) => Status::Trap.code(),
            Err(Error::Argument) => Status::InvalidArgument.code(),
            Err(Error::Exception(id)) => {
                self.exception = Some(id);
                Status::Thrown.code()
            }
            Err(
                e @ (Error::Allocation
                | Error::Limit(_)
                | Error::Overflow
                | Error::Cancelled
                | Error::Pump(_)
                | Error::InvalidState
                | Error::Host(_)),
            ) => return Err(e),
        };
        Ok(HostResult::Return(Js::Number(n)))
    }

    fn module(&self, id: usize) -> Result<&'a Module<H>, Error> {
        self.modules
            .as_ref()
            .get(id)
            .copied()
            .ok_or(Error::Argument)
    }

    async fn parse(
        &mut self,
        bytes: &[u8],
        mode: ParseMode,
        strings: bool,
        namespace: Option<&[u16]>,
    ) -> Result<f64, Error> {
        let mut remaining = self.limits;
        let module = match pin!(self.store.parse(bytes, &mut remaining)).await? {
            Ok(m) => m,
            Err(ParseError::Invalid | ParseError::Malformed | ParseError::Disallowed) => {
                return Ok(mode.reject(Status::InvalidModule));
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
                    return Ok(mode.reject(Status::InvalidBuiltin));
                }
            }
        }
        if matches!(mode, ParseMode::Validate) {
            return Ok(1.0);
        }
        let retained = jillclimb_extension_snapshot::module_size::<H>(self.limits, remaining)?;
        let len = self.modules.as_ref().len();
        self.store.charge(work_units(len)?, retained).await?;
        self.modules
            .reserve(len.checked_add(1).ok_or(Error::Overflow)?)?;
        self.modules
            .push(self.host.retain(module.with_catalog_id(len))?)?;
        number(len)
    }

    async fn command<J>(&mut self, op: Command, call: &mut HostCall<'_, J>) -> Result<f64, Error>
    where
        J: ExtensionHost,
    {
        let args = call.arguments();
        if op.needs_module_check() && self.store.check_module(self.module(at(args, 1)?)?).is_err() {
            return Ok(Status::OutOfBounds.code());
        }
        match op {
            // IDL conversion checks the brand. Options and prototype getters
            // can resize the backing buffer before we need the actual bytes.
            Command::BufferSource => {
                if call.is_buffer_source(1).map_err(|_| Error::InvalidState)? {
                    Ok(Status::Success.code())
                } else {
                    Err(Error::Argument)
                }
            }
            Command::Parse(mode) => {
                let bytes = call
                    .bytes(1)
                    .map_err(|_| Error::InvalidState)?
                    .ok_or(Error::Argument)?;
                let strings = matches!(args.get(2), Some(Js::Boolean(true)));
                let namespace = match args.get(3) {
                    Some(Js::String(id)) => {
                        Some(call.string(*id).map_err(|_| Error::InvalidState)?)
                    }
                    None | Some(Js::Null) => None,
                    _ => return Err(Error::Argument),
                };
                pin!(self.parse(bytes, mode, strings, namespace)).await
            }
            Command::Metadata(query) => {
                let view = self.module(at(args, 1)?)?.view();
                if query.scans_binary(args)? {
                    self.store.charge(work_units(view.bytes.len())?, 0).await?;
                }
                match jillclimb_extension_metadata::query(view, query, args)? {
                    Reply::Number(n) => Ok(n),
                    Reply::Copy { to, bytes } => {
                        self.store.charge(work_units(bytes.len())?, 0).await?;
                        copy(destination(call, to)?, bytes)
                    }
                }
            }
            Command::Execute(op) => pin!(self.execute(op, args)).await,
            Command::Depth => number(self.store.suspension_depth()),
            Command::Abandon => {
                self.store.abandon_to(at(args, 1)?)?;
                Ok(Status::Success.code())
            }
            Command::LastInstance => number(self.instance.ok_or(Error::InvalidState)?),
            Command::ExportAddress => {
                let instance = self.store.instance(at(args, 1)?)?;
                address(
                    self.store
                        .export_at(instance, at(args, 2)?)
                        .ok_or(Error::Argument)?,
                )
            }
            Command::FunctionIndex => Ok(f64::from(
                self.store.function_index(Extern::Func(at(args, 1)?))?,
            )),
            Command::Signature => {
                let i = at(args, 2)?;
                let ext = if at(args, 1)? == usize::from(TAG) {
                    Extern::Tag(i)
                } else {
                    Extern::Func(i)
                };
                signature(
                    self.store.owner(ext)?,
                    self.store.signature(ext)?,
                    at(args, 3)?,
                    at(args, 4)?,
                )
            }
            Command::BeginImportChecks => {
                let module = self.module(at(args, 1)?)?;
                number(self.store.begin_import_checks(module))
            }
            Command::CheckOperand => {
                let id = at(args, 2)?;
                let index = at(args, 3)?;
                let request = Request::decode(at(args, 1)?);
                let Decoded::Value(value) = unpack(args.get(4..).ok_or(Error::Argument)?)? else {
                    return Err(Error::Argument);
                };
                if matches!(
                    request,
                    Request::Command(Command::Execute(Invocation::Instantiate))
                ) {
                    let module = self.module(id)?;
                    self.store.check_import_global(module, index, value).await?;
                } else {
                    self.store
                        .check_operand(request.operand_target(id, index)?, value)
                        .await?;
                }
                Ok(Status::Success.code())
            }
            Command::Slot => self.read_slot(at(args, 1)?, at(args, 2)?),
            Command::Variable(op) => pin!(self.variable(op, args)).await,
            Command::Memory(op) => pin!(self.memory(op, call)).await,
            Command::LastException => number(self.exception.ok_or(Error::InvalidState)?),
            Command::ExceptionTag => address(self.store.exception_payload(at(args, 1)?)?.0),
            Command::ExceptionRead => {
                self.slot = Slot::Exception(at(args, 1)?);
                Ok(Status::Success.code())
            }
            Command::ExceptionNew => {
                let tag = Extern::Tag(at(args, 1)?);
                self.arguments(args, 2).await?;
                number(self.store.exception(tag, self.inputs.as_ref()).await?)
            }
        }
    }

    async fn operand(&mut self, args: &[Js]) -> Result<Value, Error> {
        match unpack(args)? {
            Decoded::Value(value) => Ok(value),
            Decoded::Wrap(reference) => Ok(Value::Ref(self.store.wrap_extern(reference).await?)),
        }
    }

    async fn arguments(&mut self, args: &[Js], start: usize) -> Result<(), Error> {
        let (parts, tail) = args
            .get(start..)
            .ok_or(Error::Argument)?
            .as_chunks::<OPERAND_WORDS>();
        if !tail.is_empty() {
            return Err(Error::Argument);
        }
        let n = parts.len();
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
        for triple in parts {
            let v = self.operand(triple).await?;
            self.inputs.push(v)?;
        }
        Ok(())
    }

    async fn collect_imports(
        &mut self,
        module: &'a Module<H>,
        mut words: &[Js],
    ) -> Result<willclimb::CollectedImports<'_, 'a, H>, Error> {
        const RAW_GLOBAL: i64 = -1;
        let mut imports = self.store.imports(module).await?;
        for import in module.view().imports {
            let (head, tail) = words.split_first().ok_or(Error::Unlinkable)?;
            words = tail;
            if matches!(import.item, Item::Global(_)) && integer(head)? == RAW_GLOBAL {
                let (operand, tail) = words
                    .split_first_chunk::<OPERAND_WORDS>()
                    .ok_or(Error::Unlinkable)?;
                words = tail;
                match unpack(operand)? {
                    Decoded::Value(value) => imports.immutable(value)?,
                    Decoded::Wrap(reference) => imports.wrapped(reference)?,
                }
            } else {
                imports.external(bind(import.item, head).ok_or(Error::Unlinkable)?)?;
            }
        }
        if !words.is_empty() {
            return Err(Error::Unlinkable);
        }
        imports.finish()
    }

    async fn execute(&mut self, op: Invocation, args: &[Js]) -> Result<f64, Error> {
        // A nested adapter may itself have been interrupted. A reply must
        // never pop its suspension in place of the one we are answering.
        let args = if matches!(op, Invocation::Resume | Invocation::Throw) {
            let (last, operands) = args.split_last().ok_or(Error::Argument)?;
            let base = usize::try_from(integer(last)?).map_err(|_| Error::Argument)?;
            if self.store.suspension_depth().checked_sub(1) != Some(base) {
                return Err(Error::Argument);
            }
            operands
        } else {
            args
        };
        self.slot = Slot::Stack;
        let step = match op {
            Invocation::Instantiate => {
                let module = self.module(at(args, 1)?)?;
                let bindings = args.get(2..).ok_or(Error::Argument)?;
                let imports = pin!(self.collect_imports(module, bindings)).await?;
                pin!(imports.link()).await?
            }
            Invocation::Call => {
                let f = Extern::Func(at(args, 1)?);
                self.arguments(args, 2).await?;
                pin!(self.store.begin_invoke(f, self.inputs.as_ref())).await?
            }
            Invocation::Resume => {
                self.arguments(args, 1).await?;
                pin!(self.store.resume(Ok(self.inputs.as_ref()))).await?
            }
            Invocation::Throw => {
                let thrown = integer(args.get(1).ok_or(Error::Argument)?)?;
                let e = usize::try_from(thrown)
                    .map_or(Error::Trap(willclimb::Trap::Unreachable), Error::Exception);
                pin!(self.store.resume(Err(e))).await?
            }
        };
        match step {
            Step::Return => Ok(Status::Success.code()),
            Step::Instance(instance) => {
                self.instance = Some(instance.index());
                Ok(Status::Success.code())
            }
            Step::Call { key, .. } => Ok(f64::from(key)),
            Step::Notify {
                memory,
                address,
                count,
            } => {
                self.slot = Slot::Notify {
                    memory,
                    address,
                    count,
                };
                Ok(Status::Notify.code())
            }
        }
    }

    fn read_slot(&self, i: usize, field: usize) -> Result<f64, Error> {
        let values = match &self.slot {
            Slot::Single(v) => core::slice::from_ref(v),
            Slot::Stack => self.store.values()?,
            Slot::Notify {
                memory,
                address,
                count,
            } => {
                return match field {
                    NOTIFY_MEMORY => number(*memory),
                    NOTIFY_OFFSET => number(*address),
                    NOTIFY_LIMIT => Ok(f64::from(*count)),
                    _ => Err(Error::Argument),
                };
            }
            Slot::Exception(id) => self.store.exception_payload(*id)?.1,
        };
        let mut v = *values.get(i).ok_or(Error::Argument)?;
        if let Value::Ref(Reference::InternalExtern(id)) = v {
            v = Value::Ref(self.store.internal_extern(id)?);
        }
        pack(v, Field::try_from(field)?)
    }

    async fn variable(&mut self, op: Variable, args: &[Js]) -> Result<f64, Error> {
        let id = at(args, 1)?;
        let global = Extern::Global(id);
        let table = Extern::Table(id);
        match op {
            Variable::GlobalType => {
                let g = self.store.global_type(global)?;
                return ty(
                    self.store.owner(global)?,
                    g.ty,
                    TypeUse::Global { mutable: g.mutable },
                );
            }
            Variable::GlobalGet => self.slot = Slot::Single(self.store.global(global)?),
            Variable::GlobalSet | Variable::GlobalNew => {
                let value = self.operand(args.get(2..).ok_or(Error::Argument)?).await?;
                if matches!(op, Variable::GlobalNew) {
                    let module = self.module(id)?;
                    return address(pin!(self.store.new_global(module, value)).await?);
                }
                self.store.global_set(global, value).await?;
            }
            Variable::TableType => {
                let (elem, bounds, _) = self.store.table_type(table)?;
                return ty(
                    self.store.owner(table)?,
                    ValType::Ref(elem),
                    TypeUse::Table { wide: bounds.wide },
                );
            }
            Variable::TableLength => return number(self.store.table_type(table)?.2),
            Variable::TableGrow | Variable::TableSet => {
                let index = at(args, 2)?;
                let value = self.operand(args.get(3..).ok_or(Error::Argument)?).await?;
                if matches!(op, Variable::TableGrow) {
                    return Ok(grown(self.store.table_grow(table, index, value).await?)?
                        .unwrap_or(Status::OutOfBounds.code()));
                }
                self.store.table_set(table, index, value).await?;
            }
            Variable::TableGet => {
                self.slot = Slot::Single(self.store.table_get(table, at(args, 2)?)?)
            }
        }
        Ok(Status::Success.code())
    }

    async fn memory<J>(&mut self, op: Memory, call: &mut HostCall<'_, J>) -> Result<f64, Error>
    where
        J: ExtensionHost,
    {
        let m = Extern::Memory(at(call.arguments(), 1)?);
        match op {
            Memory::Flags => {
                let ty = self.store.memory_type(m)?;
                Ok(f64::from(
                    (u8::from(ty.wide) << WIDE_MEMORY_BIT)
                        | (u8::from(ty.shared) << SHARED_MEMORY_BIT),
                ))
            }
            Memory::Pages => number(self.store.memory(m)?.len() >> PAGE_SHIFT),
            Memory::Grow => Ok(
                grown(self.store.memory_grow(m, at(call.arguments(), 2)?).await?)?
                    .unwrap_or(Status::OutOfBounds.code()),
            ),
            Memory::Sync(direction) => {
                // Shared buffers stay live after growth. Only their prefix
                // is exposed until JS asks for a larger alias.
                let shared = self.store.memory_type(m)?.shared;
                let id = call.mirror_id(2).map_err(|_| Error::Argument)?;
                let len = at(call.arguments(), 3)?;
                if len > self.store.memory(m)?.len() {
                    return Err(Error::Argument);
                }
                // Charge the logical transfer regardless of which bytes changed.
                self.store.charge(work_units(len)?, 0).await?;
                self.store
                    .sync_memory(m, id, len, direction, |memory, transfer| {
                        call.sync_buffer(2, shared, memory, transfer).map_err(|e| {
                            if matches!(e, js::Fault::InvalidState) {
                                Error::Argument
                            } else {
                                Error::InvalidState
                            }
                        })
                    })?;
                Ok(Status::Success.code())
            }
            Memory::Generation => number(self.store.memory_epoch(m)?),
        }
    }
}

/// Numbers only cross the private service boundary. Keep this table in
/// sync with api.js; each handler accepts only its own operations.
enum Request {
    Bind,
    CallbackIntrinsic,
    FunctionIntrinsic(js::RealmIntrinsic),
    AliasShared,
    Detach,
    Command(Command),
    Unknown,
}

impl Request {
    const fn decode(selector: usize) -> Self {
        let command = match selector {
            0 => Command::Parse(ParseMode::Validate),
            1 => Command::Parse(ParseMode::Retain),
            2 => Command::Metadata(Query::ImportCount),
            3 => Command::Metadata(Query::ExportCount),
            4 => Command::Metadata(Query::ImportKind),
            5 => Command::Metadata(Query::ExportKind),
            6 => Command::Metadata(Query::Name),
            7 => Command::Metadata(Query::CustomCount),
            8 => Command::Metadata(Query::CustomLength),
            9 => Command::Metadata(Query::CustomCopy),
            10 => Command::Metadata(Query::ImportType),
            11 => Command::Metadata(Query::ImportSignature),
            12 => Command::Execute(Invocation::Instantiate),
            13 => Command::LastInstance,
            14 => Command::ExportAddress,
            15 => Command::FunctionIndex,
            16 => Command::Signature,
            17 => Command::Execute(Invocation::Call),
            18 => Command::Execute(Invocation::Resume),
            19 => Command::Execute(Invocation::Throw),
            20 => Command::Slot,
            21 => Command::Variable(Variable::GlobalType),
            22 => Command::Variable(Variable::GlobalGet),
            23 => Command::Variable(Variable::GlobalSet),
            24 => Command::Variable(Variable::TableType),
            25 => Command::Variable(Variable::TableLength),
            26 => Command::Variable(Variable::TableGrow),
            27 => Command::Variable(Variable::TableGet),
            28 => Command::Variable(Variable::TableSet),
            29 => Command::Memory(Memory::Flags),
            30 => Command::Memory(Memory::Pages),
            31 => Command::Memory(Memory::Grow),
            32 => Command::Memory(Memory::Sync(willclimb::SyncDirection::Publish)),
            33 => Command::Memory(Memory::Sync(willclimb::SyncDirection::Refresh)),
            34 => return Self::Detach,
            35 => Command::LastException,
            36 => Command::ExceptionTag,
            37 => Command::ExceptionRead,
            38 => Command::ExceptionNew,
            39 => Command::Variable(Variable::GlobalNew),
            40 => Command::Memory(Memory::Generation),
            42 => return Self::AliasShared,
            99 => return Self::Bind,
            100 => Command::CheckOperand,
            101 => Command::BeginImportChecks,
            120 => return Self::FunctionIntrinsic(js::RealmIntrinsic::ObjectPrototype),
            121 => return Self::FunctionIntrinsic(js::RealmIntrinsic::ErrorPrototype),
            122 => Command::BufferSource,
            130 => return Self::CallbackIntrinsic,
            140 => Command::Depth,
            141 => Command::Abandon,
            _ => return Self::Unknown,
        };
        Self::Command(command)
    }

    const fn operand_target(self, id: usize, index: usize) -> Result<Operand, Error> {
        let Self::Command(command) = self else {
            return Err(Error::Argument);
        };
        if matches!(command, Command::Execute(Invocation::Call)) {
            Ok(Operand::Parameter(Extern::Func(id), index))
        } else if matches!(command, Command::Execute(Invocation::Resume)) {
            Ok(Operand::CallbackResult(index))
        } else if matches!(
            command,
            Command::Variable(Variable::TableGrow | Variable::TableSet)
        ) {
            Ok(Operand::TableElement(Extern::Table(id)))
        } else if matches!(command, Command::ExceptionNew) {
            Ok(Operand::Parameter(Extern::Tag(id), index))
        } else {
            Err(Error::Argument)
        }
    }
}

#[derive(Clone, Copy)]
enum Command {
    Parse(ParseMode),
    Metadata(Query),
    Execute(Invocation),
    LastInstance,
    ExportAddress,
    FunctionIndex,
    Signature,
    Slot,
    Variable(Variable),
    Memory(Memory),
    LastException,
    ExceptionTag,
    ExceptionRead,
    ExceptionNew,
    CheckOperand,
    BeginImportChecks,
    BufferSource,
    Depth,
    Abandon,
}

impl Command {
    const fn is_table_access(self) -> bool {
        matches!(
            self,
            Self::Variable(Variable::TableGet | Variable::TableSet)
        )
    }

    const fn needs_module_check(self) -> bool {
        matches!(
            self,
            Self::Execute(Invocation::Instantiate) | Self::Variable(Variable::GlobalNew)
        )
    }
}

#[derive(Clone, Copy)]
enum ParseMode {
    Validate,
    Retain,
}

impl ParseMode {
    const fn reject(self, reason: Status) -> f64 {
        match self {
            Self::Validate => 0.0,
            Self::Retain => reason.code(),
        }
    }
}

#[derive(Clone, Copy)]
enum Invocation {
    Instantiate,
    Call,
    Resume,
    Throw,
}

#[derive(Clone, Copy)]
enum Variable {
    GlobalType,
    GlobalGet,
    GlobalSet,
    GlobalNew,
    TableType,
    TableLength,
    TableGrow,
    TableGet,
    TableSet,
}

#[derive(Clone, Copy)]
enum Memory {
    Flags,
    Pages,
    Grow,
    Sync(willclimb::SyncDirection),
    Generation,
}

enum Status {
    Success,
    InvalidModule,
    LinkError,
    Trap,
    InvalidArgument,
    OutOfBounds,
    Thrown,
    Notify,
    InvalidBuiltin,
}

impl Status {
    const fn code(self) -> f64 {
        match self {
            Self::Success => 0.0,
            Self::InvalidModule => -1.0,
            Self::LinkError => -2.0,
            Self::Trap => -3.0,
            Self::InvalidArgument => -4.0,
            Self::OutOfBounds => -5.0,
            Self::Thrown => -6.0,
            Self::Notify => -7.0,
            Self::InvalidBuiltin => -8.0,
        }
    }
}

enum Slot {
    Notify {
        memory: usize,
        address: usize,
        count: u32,
    },
    Stack,
    Single(Value),
    Exception(usize),
}

/// Install only in a pristine realm. Guest code never sees the raw service
/// and cannot replace the intrinsics used to install the bindings.
pub async fn realm<'h, J>(
    host: &'h J,
    policy: &js::Policy,
    service: ExtensionId,
) -> Result<Realm<'h, J>, SetupError<J::Error>>
where
    J: Runtime,
{
    let program = pin!(js::compile(
        host,
        API,
        js::CompileOptions::default(),
        policy
    ))
    .await
    .map_err(SetupError::Compile)?;
    let realm = Realm::new(host, policy);
    pin!(realm.install(
        None,
        "__willclimb",
        HostBinding::Function { arity: 1, service }
    ))
    .await
    .map_err(SetupError::Execute)?;
    pin!(realm.install_adapter(&program))
        .await
        .map_err(SetupError::Execute)?;
    Ok(realm)
}

const fn callback_intrinsic(selector: usize) -> Result<js::RealmIntrinsic, Error> {
    Ok(match selector {
        0 => js::RealmIntrinsic::TypeError,
        1 => js::RealmIntrinsic::ReflectApply,
        2 => js::RealmIntrinsic::BigIntAsIntN,
        3 => js::RealmIntrinsic::MathMax,
        4 => js::RealmIntrinsic::ReflectGet,
        5 => js::RealmIntrinsic::Object,
        6 => js::RealmIntrinsic::FunctionPrototype,
        7 => js::RealmIntrinsic::Proxy,
        8 => js::RealmIntrinsic::Array,
        9 => js::RealmIntrinsic::Error,
        _ => return Err(Error::InvalidState),
    })
}

fn destination<'a, J>(call: &'a mut HostCall<'_, J>, i: usize) -> Result<&'a mut [u8], Error>
where
    J: ExtensionHost,
{
    call.bytes_mut(i)
        .map_err(|_| Error::InvalidState)?
        .ok_or(Error::Argument)
}
const fn copy(target: &mut [u8], source: &[u8]) -> Result<f64, Error> {
    if target.len() != source.len() {
        return Err(Error::Argument);
    }
    target.copy_from_slice(source);
    Ok(Status::Success.code())
}
fn work_units(n: usize) -> Result<u64, Error> {
    u64::try_from(n).map_err(|_| Error::Overflow)
}
