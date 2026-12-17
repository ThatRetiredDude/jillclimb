//! Opt-in JavaScript bindings for one realm and one WebAssembly store.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::size_of;
use core::pin::pin;

use jillclimb::{
    self as js, ExtensionHost, ExtensionId, HostBinding, HostCall, HostResult, Realm, Runtime,
    Value as Js,
};
use jillclimb_extension_metadata::Reply;
use jillclimb_extension_operands::{
    address, at, bind, grown, integer, number, pack, signature, ty, unpack,
};
use willclimb::module::ValType;
use willclimb::{
    Buffer, Error, Extern, Limits, Module, Operand, ParseError, Policy, Reference, Resource,
    SnapshotReader, SnapshotWriter, Step, Store, Value,
};

pub use jillclimb_extension_snapshot::{Checkpoint, Modules, SNAPSHOT_VERSION};
pub use willclimb::EmbeddingLimits;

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
    bound: Option<js::ObjectId>,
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
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, Error> {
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
    /// The JS realm must be restored separately from the same checkpoint pair.
    pub async fn restore(
        host: &'a H,
        policy: Policy,
        limits: Limits,
        saved: &Checkpoint,
        reader: &mut impl SnapshotReader,
    ) -> Result<Self, Error> {
        let state = pin!(jillclimb_extension_snapshot::restore(
            host, policy, limits, saved, reader
        ))
        .await?;
        let mut inputs = host.buffer();
        inputs.reserve(saved.capacity)?;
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
        let op = at(call.arguments(), 0)?;
        if op == 99 && self.bound.is_none() {
            let Some(&Js::Object(binding)) = call.arguments().get(1) else {
                return Err(Error::InvalidState);
            };
            self.bound = Some(binding);
            return Ok(HostResult::Return(Js::Number(0.0)));
        }
        if self.bound.is_none() || op == 99 {
            return Err(Error::InvalidState);
        }
        self.store.charge(1, 0).await?;
        if op == 130 {
            let intrinsic = match at(call.arguments(), 2)? {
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
            };
            let id = call
                .associated_intrinsic(1, intrinsic)
                .map_err(|_| Error::InvalidState)?
                .ok_or(Error::InvalidState)?;
            return Ok(HostResult::Return(Js::Object(id)));
        }
        if matches!(op, 120 | 121) {
            let Some(&Js::Object(function)) = call.arguments().get(1) else {
                return Err(Error::Argument);
            };
            let intrinsic = if op == 120 {
                js::RealmIntrinsic::ObjectPrototype
            } else {
                js::RealmIntrinsic::ErrorPrototype
            };
            return Ok(HostResult::FunctionIntrinsic {
                function,
                intrinsic,
            });
        }
        if op == 42 {
            let previous = matches!(call.arguments().get(1), Some(Js::Object(_))).then_some(1);
            return Ok(HostResult::AliasLocalShared { previous, next: 2 });
        }
        if op == 34 {
            call.protect_buffer(1, false)
                .map_err(|_| Error::InvalidState)?;
            return Ok(HostResult::DetachArrayBuffer {
                buffer: *call.arguments().get(1).ok_or(Error::Argument)?,
                key: None,
            });
        }
        let result = pin!(self.command(op, &mut call)).await;
        let n = match result {
            Ok(n) => n,
            Err(Error::Unlinkable) => -2.0,
            Err(Error::Trap(_)) if matches!(op, 27 | 28) => -5.0,
            Err(Error::Trap(_) | Error::Exhaustion) => -3.0,
            Err(Error::Argument) => -4.0,
            Err(Error::Exception(id)) => {
                self.exception = Some(id);
                -6.0
            }
            Err(
                e @ (Error::Allocation
                | Error::Limit(_)
                | Error::Overflow
                | Error::Cancelled
                | Error::Pump(_)
                | Error::InvalidState
                | Error::Host(_)
                | Error::SnapshotVersion
                | Error::SnapshotIdentity),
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
        validate: bool,
        strings: bool,
        namespace: Option<&[u16]>,
    ) -> Result<f64, Error> {
        let mut remaining = self.limits;
        let module = match pin!(self.store.parse(bytes, &mut remaining)).await? {
            Ok(m) => m,
            Err(ParseError::Invalid | ParseError::Malformed | ParseError::Disallowed) => {
                return Ok(if validate { 0.0 } else { -1.0 });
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
                    return Ok(if validate { 0.0 } else { -8.0 });
                }
            }
        }
        if validate {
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

    async fn command<J>(&mut self, op: usize, call: &mut HostCall<'_, J>) -> Result<f64, Error>
    where
        J: ExtensionHost,
    {
        let args = call.arguments();
        if matches!(op, 12 | 39) && self.store.check_module(self.module(at(args, 1)?)?).is_err() {
            return Ok(-5.0);
        }
        match op {
            // IDL conversion checks the brand. Options and prototype getters
            // can resize the backing buffer before we need the actual bytes.
            122 => {
                if call.is_buffer_source(1).map_err(|_| Error::InvalidState)? {
                    Ok(0.0)
                } else {
                    Err(Error::Argument)
                }
            }
            0 | 1 => {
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
                pin!(self.parse(bytes, op == 0, strings, namespace)).await
            }
            2..=11 => {
                let view = self.module(at(args, 1)?)?.view();
                if matches!(op, 7..=9) || op == 6 && at(args, 2)? == 3 {
                    self.store.charge(work_units(view.bytes.len())?, 0).await?;
                }
                match jillclimb_extension_metadata::query(view, op, args)? {
                    Reply::Number(n) => Ok(n),
                    Reply::Copy { to, bytes } => {
                        self.store.charge(work_units(bytes.len())?, 0).await?;
                        copy(destination(call, to)?, bytes)
                    }
                }
            }
            12 | 17..=19 => pin!(self.execute(op, args)).await,
            140 => number(self.store.suspension_depth()),
            141 => {
                self.store.abandon_to(at(args, 1)?)?;
                Ok(0.0)
            }
            13 => number(self.instance.ok_or(Error::InvalidState)?),
            14 => {
                let instance = self.store.instance(at(args, 1)?)?;
                address(
                    self.store
                        .export_at(instance, at(args, 2)?)
                        .ok_or(Error::Argument)?,
                )
            }
            15 => Ok(f64::from(
                self.store.function_index(Extern::Func(at(args, 1)?))?,
            )),
            16 => {
                let i = at(args, 2)?;
                let ext = if at(args, 1)? == 4 {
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
            100 => {
                let id = at(args, 2)?;
                let index = at(args, 3)?;
                let target = match at(args, 1)? {
                    17 => Operand::Parameter(Extern::Func(id), index),
                    18 => Operand::CallbackResult(index),
                    26 | 28 => Operand::TableElement(Extern::Table(id)),
                    38 => Operand::Parameter(Extern::Tag(id), index),
                    _ => return Err(Error::Argument),
                };
                let (value, false) = unpack(args.get(4..).ok_or(Error::Argument)?)? else {
                    return Err(Error::Argument);
                };
                self.store.check_operand(target, value).await?;
                Ok(0.0)
            }
            20 => self.read_slot(at(args, 1)?, at(args, 2)?),
            21..=28 | 39 => pin!(self.variable(op, args)).await,
            29..=33 | 40 => pin!(self.memory(op, call)).await,
            35 => number(self.exception.ok_or(Error::InvalidState)?),
            36 => address(self.store.exception_payload(at(args, 1)?)?.0),
            37 => {
                self.slot = Slot::Exception(at(args, 1)?);
                Ok(0.0)
            }
            38 => {
                let tag = Extern::Tag(at(args, 1)?);
                self.arguments(args, 2).await?;
                number(self.store.exception(tag, self.inputs.as_ref()).await?)
            }
            _ => Err(Error::Argument),
        }
    }

    async fn operand(&mut self, args: &[Js]) -> Result<Value, Error> {
        let (value, wrap) = unpack(args)?;
        if wrap {
            Ok(Value::Ref(
                self.store.wrap_extern(value.reference()?).await?,
            ))
        } else {
            Ok(value)
        }
    }

    async fn arguments(&mut self, args: &[Js], start: usize) -> Result<(), Error> {
        let (parts, tail) = args.get(start..).ok_or(Error::Argument)?.as_chunks::<3>();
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

    async fn execute(&mut self, op: usize, args: &[Js]) -> Result<f64, Error> {
        // A nested adapter may itself have been interrupted. A reply must
        // never pop its suspension in place of the one we are answering.
        let args = if matches!(op, 18 | 19) {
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
            12 => {
                let module = self.module(at(args, 1)?)?;
                let bindings = args.get(2..).ok_or(Error::Argument)?;
                let view = module.view();
                let imports = view.imports;
                if bindings.len() != imports.len() {
                    return Err(Error::Unlinkable);
                }
                let mut pairs = imports.iter().zip(bindings);
                pin!(self.store.begin_instantiate(module, move |_, _, _| {
                    let (import, value) = pairs.next()?;
                    bind(import.item, value)
                }))
                .await?
            }
            17 => {
                let f = Extern::Func(at(args, 1)?);
                self.arguments(args, 2).await?;
                pin!(self.store.begin_invoke(f, self.inputs.as_ref())).await?
            }
            18 => {
                self.arguments(args, 1).await?;
                pin!(self.store.resume(Ok(self.inputs.as_ref()))).await?
            }
            19 => {
                let thrown = integer(args.get(1).ok_or(Error::Argument)?)?;
                let e = usize::try_from(thrown)
                    .map_or(Error::Trap(willclimb::Trap::Unreachable), Error::Exception);
                pin!(self.store.resume(Err(e))).await?
            }
            _ => return Err(Error::Argument),
        };
        match step {
            Step::Return => Ok(0.0),
            Step::Instance(instance) => {
                self.instance = Some(instance.index());
                Ok(0.0)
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
                Ok(-7.0)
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
                    0 => number(*memory),
                    1 => number(*address),
                    2 => Ok(f64::from(*count)),
                    _ => Err(Error::Argument),
                };
            }
            Slot::Exception(id) => self.store.exception_payload(*id)?.1,
        };
        let mut v = *values.get(i).ok_or(Error::Argument)?;
        if let Value::Ref(Reference::InternalExtern(id)) = v {
            v = Value::Ref(self.store.internal_extern(id)?);
        }
        pack(v, field)
    }

    async fn variable(&mut self, op: usize, args: &[Js]) -> Result<f64, Error> {
        let id = at(args, 1)?;
        let global = Extern::Global(id);
        let table = Extern::Table(id);
        match op {
            21 => {
                let g = self.store.global_type(global)?;
                return ty(self.store.owner(global)?, g.ty, g.mutable);
            }
            22 => self.slot = Slot::Single(self.store.global(global)?),
            23 | 39 => {
                let value = self.operand(args.get(2..).ok_or(Error::Argument)?).await?;
                if op == 39 {
                    let module = self.module(id)?;
                    return address(pin!(self.store.new_global(module, value)).await?);
                }
                self.store.global_set(global, value).await?;
            }
            24 => {
                let (elem, bounds, _) = self.store.table_type(table)?;
                return ty(self.store.owner(table)?, ValType::Ref(elem), bounds.wide);
            }
            25 => return number(self.store.table_type(table)?.2),
            26 | 28 => {
                let index = at(args, 2)?;
                let value = self.operand(args.get(3..).ok_or(Error::Argument)?).await?;
                if op == 26 {
                    return grown(self.store.table_grow(table, index, value).await?);
                }
                self.store.table_set(table, index, value).await?;
            }
            27 => self.slot = Slot::Single(self.store.table_get(table, at(args, 2)?)?),
            _ => return Err(Error::Argument),
        }
        Ok(0.0)
    }

    async fn memory<J>(&mut self, op: usize, call: &mut HostCall<'_, J>) -> Result<f64, Error>
    where
        J: ExtensionHost,
    {
        let m = Extern::Memory(at(call.arguments(), 1)?);
        match op {
            29 => {
                let ty = self.store.memory_type(m)?;
                Ok(f64::from(
                    (u8::from(ty.wide) << 2) | (u8::from(ty.shared) << 1),
                ))
            }
            30 => number(self.store.memory(m)?.len() >> 16),
            31 => grown(self.store.memory_grow(m, at(call.arguments(), 2)?).await?),
            32 | 33 => {
                // Shared buffers stay live after growth. Only their prefix
                // is exposed until JS asks for a larger alias.
                let shared = self.store.memory_type(m)?.shared;
                let len = if shared {
                    at(call.arguments(), 3)?
                } else {
                    self.store.memory(m)?.len()
                };
                // Charge the logical transfer. A snapshot can discard the
                // cached ranges without changing observable fuel usage.
                self.store.charge(work_units(len)?, 0).await?;
                self.store.sync_memory(m, |bytes, modified| {
                    let bytes = bytes.get_mut(..len).ok_or(Error::InvalidState)?;
                    let modified = modified.start.min(len)..modified.end.min(len);
                    call.sync_buffer(2, shared, bytes, (op == 33).then_some(modified))
                        .map_err(|_| Error::InvalidState)
                })?;
                Ok(0.0)
            }
            40 => number(self.store.memory_epoch(m)?),
            _ => Err(Error::Argument),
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
    pin!(realm.execute(&program))
        .await
        .map_err(SetupError::Execute)?;
    Ok(realm)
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
    Ok(0.0)
}
fn work_units(n: usize) -> Result<u64, Error> {
    u64::try_from(n).map_err(|_| Error::Overflow)
}
