//! Admit constructor results into stable host storage.
//! Save the module catalog in JavaScript handle order, then the Wasm store.
//! Capture both interpreters together between top-level executions.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::size_of;
use core::ops::Deref;
use core::pin::pin;

use jillclimb::{
    ExecutionError, ExtensionHost, ExtensionId, ExtensionOwner, HandleId, NativeCall, Realm,
    Runtime, SavedObject, ServiceRoot, Value as Js,
};
use jillclimb_extension_operands::{Decoded, OPERAND_WORDS, unpack};
use willclimb::{
    self as wasm, BridgePayer, Buffer, Error, FuncAddr, Host, Limit, Limits, Module, ParseError,
    Policy, Record, Resource, SignatureAddr, SnapshotError, SnapshotReader, SnapshotWriter, Step,
    Store, Value, module,
};

// Version 11 pairs per-definition maxima and a persistent grant with native
// methods. Their IDs and private context records in the JS heap are part of
// this format.
pub const SNAPSHOT_VERSION: u32 = 11;

/// Fallible, in-memory storage for immutable modules. References must
/// remain stable until the store is dropped. No I/O.
pub trait Modules: Host + module::CatalogHost + Sized {
    fn retain(&self, module: CatalogEntry<Self>) -> Result<&CatalogEntry<Self>, Error>;
}

/// Only an admitted constructor result or a restored catalog image can
/// enter stable storage. Validation-only parses never produce this type.
#[repr(transparent)]
pub struct CatalogEntry<H: Modules>(Module<H>);

/// Admit a complete restored catalog under the same host limits as live
/// compilation. Dropping the lease returns its slots. Do not publish code
/// or hold a lock across the lifetime of the lease.
pub trait RestoreModules: Host + module::CatalogHost + Sized {
    type Lease<'a>: Send + Sync
    where
        Self: 'a;

    fn reserve_modules(&self, count: usize) -> Result<Self::Lease<'_>, Error>;
}

/// Owns the immutable code borrowed by one restored bridge. Keep it with
/// the paired JS state. Drop it if either restore fails or is cancelled,
/// or reuse it for another attempt after dropping the previous bridge.
pub struct RestoreCatalog<'h, H: RestoreModules> {
    host: &'h H,
    images: Option<H::Buffer<Option<Module<H>>>>,
    lease: Option<H::Lease<'h>>,
}

impl<'h, H: RestoreModules> RestoreCatalog<'h, H> {
    pub const fn new(host: &'h H) -> Self {
        Self {
            host,
            images: None,
            lease: None,
        }
    }
}

/// Module handles and operand scratch share the store's retained charge.
pub struct Catalog<'a, H: Host, G = ()> {
    grant: G,
    payer: BridgePayer,
    buffer: H::Buffer<Value>,
    capacity: usize,
    limits: Limits,
    modules: Option<Entries<'a, H>>,
}

impl<'a, H: Modules, G> Catalog<'a, H, G> {
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    fn clear(&mut self, host: &H) -> Result<(), Error> {
        self.buffer.truncate(0);
        running(host)?;
        if !self.buffer.as_ref().is_empty() {
            return Err(Error::InvalidState);
        }
        running(host)
    }

    /// Bind the arguments to the store and function that admitted their arity.
    pub async fn arguments<'b, 's>(
        &'b mut self,
        store: &'b mut Store<'s, H>,
        words: &'b [Js],
        function: FuncAddr,
    ) -> Result<Arguments<'b, 's, H>, Error> {
        let values = self.decode(store, words, function).await?;
        Ok(Arguments {
            store,
            function,
            values,
        })
    }

    async fn decode<'b>(
        &'b mut self,
        store: &mut Store<'_, H>,
        args: &'b [Js],
        function: FuncAddr,
    ) -> Result<Prepared<'b>, Error> {
        self.payer.check(store)?;
        let signature = willclimb_engine::bridge_signature(store, SignatureAddr::Func(function))?;
        let params = signature.params;
        let (parts, tail) = args.as_chunks::<OPERAND_WORDS>();
        if !tail.is_empty() || parts.len() != params.len() {
            return Err(Error::Argument);
        }
        let values = self.scratch(store, parts.len()).await?;
        let mut wrappers = None;
        // Reject incompatible projections before issuing any wrapper IDs.
        // Live references and concrete subtypes still require store admission.
        for ((slot, triple), ty) in values.iter_mut().zip(parts).zip(params) {
            use module::ValType;
            match (unpack(triple)?, ty) {
                (Decoded::Wrap(_), ValType::Ref(r)) if r.heap == module::HeapType::Extern => {
                    wrappers = Some(parts);
                }
                (Decoded::Value(value @ Value::I32(_)), ValType::I32)
                | (Decoded::Value(value @ Value::I64(_)), ValType::I64)
                | (Decoded::Value(value @ Value::F32(_)), ValType::F32)
                | (Decoded::Value(value @ Value::F64(_)), ValType::F64) => *slot = value,
                (Decoded::Value(Value::Ref(reference)), ValType::Ref(expected)) => {
                    if !accepts_projection(signature.types, *expected, reference)? {
                        return Err(Error::Argument);
                    }
                    *slot = Value::Ref(reference);
                }
                _ => return Err(Error::Argument),
            }
        }
        Ok(Prepared { values, wrappers })
    }

    /// Lend one allocation through conversion and handoff. Old contents must
    /// remain unreadable even when the host keeps previously initialized rows.
    pub async fn inputs(
        &mut self,
        store: &mut Store<'_, H>,
        n: usize,
    ) -> Result<NativeInputs<'_>, Error> {
        Ok(NativeInputs {
            values: self.scratch(store, n).await?,
            written: 0,
        })
    }

    async fn scratch(&mut self, store: &mut Store<'_, H>, n: usize) -> Result<&mut [Value], Error> {
        self.payer.check(store)?;
        let host = self.modules.as_ref().ok_or(Error::InvalidState)?.host;
        let extra = n
            .saturating_sub(self.capacity)
            .checked_mul(size_of::<Value>())
            .ok_or(Error::Overflow)?;
        let work = u64::try_from(n).map_err(|_| Error::Overflow)?;
        if n > self.capacity {
            store
                .admit_retention(&self.payer, work, extra)
                .await?
                .publish(|| {
                    self.clear(host)?;
                    self.buffer.reserve(n)?;
                    self.capacity = n;
                    Ok(())
                })?;
        } else {
            store.charge(work).await?;
        }

        // The host supplies initialized scratch, never the decoded operands.
        // Lend this exact slice to Wasm without reacquiring a host view.
        // A successful reservation must remain charged even if the host
        // stopped during allocation. Check before another loan can resume it.
        running(host)?;
        let initialized = self.buffer.as_ref().len();
        running(host)?;
        for _ in initialized..n {
            seed(host, &mut self.buffer, Value::I32(0))?;
        }
        let values = self.buffer.as_mut();
        running(host)?;
        if values.len() != initialized.max(n) || values.len() > self.capacity {
            return Err(Error::InvalidState);
        }
        values.get_mut(..n).ok_or(Error::InvalidState)
    }

    /// Next constructor handle, independent of the host's row view.
    pub fn module_count(&self) -> Result<usize, Error> {
        Ok(self.modules.as_ref().ok_or(Error::InvalidState)?.issued)
    }

    pub fn module(&self, id: usize) -> Result<&'a Module<H>, Error> {
        self.modules.as_ref().ok_or(Error::InvalidState)?.module(id)
    }

    fn entries(&self) -> Result<&[Option<&'a Module<H>>], Error> {
        self.modules.as_ref().ok_or(Error::InvalidState)?.entries()
    }

    pub async fn parse(
        &mut self,
        store: &mut Store<'a, H>,
        bytes: &[u8],
        mode: ParseMode,
        strings: bool,
        namespace: Option<&[u16]>,
    ) -> Result<Parsed, Error> {
        pin!(self.parse_parts(store, &[bytes], mode, strings, namespace)).await
    }

    pub async fn parse_parts(
        &mut self,
        store: &mut Store<'a, H>,
        parts: &[&[u8]],
        mode: ParseMode,
        strings: bool,
        namespace: Option<&[u16]>,
    ) -> Result<Parsed, Error> {
        self.payer.check(store)?;
        let mut remaining = self.limits;
        let Ok(module) = pin!(store.parse_parts(parts, &mut remaining)).await? else {
            return Ok(Parsed::InvalidModule);
        };
        // Check options on the borrowed view while the parse result is
        // still local. Only a successful constructor needs a stable handle.
        let compatible =
            jillclimb_extension_metadata::compatible(store, &module, strings, namespace).await?;
        if !compatible || matches!(mode, ParseMode::Validate) {
            // Releasing the temporary module runs host buffer destructors.
            drop(module);
            store.check()?;
            return Ok(if compatible {
                Parsed::Validated
            } else {
                Parsed::InvalidBuiltin
            });
        }
        let retained = module_size::<H>(self.limits, remaining)?;
        let len = self.entries()?.len();
        store
            .admit_retention(
                &self.payer,
                u64::try_from(len).map_err(|_| Error::Overflow)?,
                retained,
            )
            .await?
            .publish(|| {
                let entries = self.modules.as_mut().ok_or(Error::InvalidState)?;
                let result = entries.install(module);
                if result.is_err() && entries.rows.as_ref().len() != len {
                    // A destructive reservation or failed append can erase
                    // a module still named by a JS handle. Never reuse that
                    // identifier or checkpoint fewer modules than we charged.
                    self.modules = None;
                    return Err(Error::InvalidState);
                }
                result
            })?;
        Ok(Parsed::Retained(len))
    }
}

impl<'a, H: Modules> Catalog<'a, H> {
    pub fn new(host: &'a H, policy: Policy, limits: Limits) -> Result<(Self, Store<'a, H>), Error> {
        let (store, payer) = Store::with_retention(host, policy)?;
        let catalog = Self {
            grant: (),
            payer,
            limits,
            modules: Some(Entries::new(host)),
            buffer: host.buffer(),
            capacity: 0,
        };
        Ok((catalog, store))
    }

    fn bind(self, grant: Grant) -> Catalog<'a, H, Grant> {
        Catalog {
            grant,
            payer: self.payer,
            buffer: self.buffer,
            capacity: self.capacity,
            limits: self.limits,
            modules: self.modules,
        }
    }

    /// Reserve a permanent root only after constructing the native namespace.
    pub fn grant<J>(
        self,
        store: &Store<'a, H>,
        grant: jillclimb::NativeInstallation<'_, '_, J>,
    ) -> Result<Catalog<'a, H, Grant>, Error>
    where
        J: ExtensionHost,
    {
        self.payer.check(store)?;
        store.check()?;
        // Acquiring the JS reference polls a different host. Recheck this
        // store before converting the temporary claim into a permanent root.
        let (owner, service, pending) = grant.prepare().map_err(|_| Error::InvalidState)?;
        store.check()?;
        let object = pending.commit();
        Ok(self.bind(Grant {
            owner,
            object,
            service,
        }))
    }
}

impl<H: Modules> Catalog<'_, H, Grant> {
    pub fn accepts<J>(&self, call: &NativeCall<'_, J>) -> bool
    where
        J: ExtensionHost,
    {
        let (_, service) = call.grant();
        let Some(binding) = call.binding() else {
            return false;
        };
        call.method_id().is_some()
            && call.owner() == Some(self.grant.owner)
            && service == self.grant.service
            && call
                .resolve(self.grant.object.key())
                .is_ok_and(|current| current == Js::Object(binding))
    }
}

/// A native argument or result batch is readable only when every slot has
/// been overwritten on this loan. Dropping a partial batch publishes nothing.
pub struct NativeInputs<'a> {
    values: &'a mut [Value],
    written: usize,
}

impl<'a> NativeInputs<'a> {
    pub fn push(&mut self, value: Value) -> Result<(), Error> {
        let slot = self
            .values
            .get_mut(self.written)
            .ok_or(Error::InvalidState)?;
        *slot = value;
        self.written = self.written.checked_add(1).ok_or(Error::Overflow)?;
        Ok(())
    }

    pub const fn finish(self) -> Result<&'a [Value], Error> {
        if self.written != self.values.len() {
            return Err(Error::InvalidState);
        }
        Ok(self.values)
    }
}

/// References in decoded operands are local to one store.
#[must_use]
pub struct Arguments<'b, 's, H: Host> {
    store: &'b mut Store<'s, H>,
    function: FuncAddr,
    values: Prepared<'b>,
}

impl<H: Host> Arguments<'_, '_, H> {
    pub async fn call(self) -> Result<Step, Error> {
        let values = self.values.resolve(self.store).await?;
        pin!(willclimb_engine::bridge_call(
            self.store,
            self.function,
            values
        ))
        .await
    }
}

/// Scratch cannot be read until every pending wrapper slot is filled.
/// Keep the validated triples borrowed so abandoning the call issues no IDs.
struct Prepared<'b> {
    values: &'b mut [Value],
    wrappers: Option<&'b [[Js; OPERAND_WORDS]]>,
}

impl<'b> Prepared<'b> {
    async fn resolve<H>(self, store: &mut Store<'_, H>) -> Result<&'b [Value], Error>
    where
        H: Host,
    {
        if let Some(parts) = self.wrappers {
            for (slot, triple) in self.values.iter_mut().zip(parts) {
                if let Decoded::Wrap(reference) = unpack(triple)? {
                    let id = willclimb_engine::bridge_wrap(store, reference).await?;
                    *slot = Value::Ref(wasm::Reference::InternalExtern(id));
                }
            }
        }
        Ok(self.values)
    }
}

/// Includes compiled images that have no instance yet.
struct Entries<'a, H: Host> {
    host: &'a H,
    rows: H::Buffer<Option<&'a Module<H>>>,
    issued: usize,
}

impl<'a, H: Host> Entries<'a, H> {
    fn new(host: &'a H) -> Self {
        Self {
            host,
            rows: host.buffer(),
            issued: 0,
        }
    }

    fn module(&self, id: usize) -> Result<&'a Module<H>, Error> {
        let module = self
            .entries()?
            .get(id)
            .ok_or(Error::Argument)?
            .ok_or(Error::InvalidState)?;
        if module.catalog_id() != Some(id) {
            return Err(Error::InvalidState);
        }
        Ok(module)
    }

    fn entries(&self) -> Result<&[Option<&'a Module<H>>], Error> {
        running(self.host)?;
        let rows = self.rows.as_ref();
        running(self.host)?;
        if rows.len() != self.issued {
            return Err(Error::InvalidState);
        }
        Ok(rows)
    }

    /// Secure space before handing the module to the stable host arena.
    /// An arena replay must leave the slot and live charge unpublished.
    fn install(&mut self, module: Module<H>) -> Result<(), Error>
    where
        H: Modules,
    {
        let next = self.issued.checked_add(1).ok_or(Error::Overflow)?;
        ModuleAppend {
            entries: self,
            next,
            ordered: false,
        }
        .publish(module)
    }

    fn ordered(
        &mut self,
        len: usize,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<&mut [Option<&'a Module<H>>], Error> {
        let id = self.issued;
        let rows = self.slots(len, check)?;
        // A host reservation or append can permute older handles while
        // preserving the extent. Each swap fixes one immutable ordinal,
        // so this stays within the linear work admitted by the constructor.
        for index in 0..id {
            loop {
                let target = match rows.get(index).ok_or(Error::InvalidState)? {
                    Some(image) => image
                        .catalog_id()
                        .filter(|n| *n < id)
                        .ok_or(Error::InvalidState)?,
                    None => id,
                };
                if target == index {
                    break;
                }
                let [source, destination] = rows
                    .get_disjoint_mut([index, target])
                    .map_err(|_| Error::InvalidState)?;
                if source.map(Module::catalog_id) == destination.map(Module::catalog_id) {
                    return Err(Error::InvalidState);
                }
                core::mem::swap(source, destination);
            }
        }
        Ok(rows)
    }

    fn slots(
        &mut self,
        next: usize,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<&mut [Option<&'a Module<H>>], Error> {
        check()?;
        let read = self.rows.as_ref();
        check()?;
        if read.len() != next {
            return Err(Error::InvalidState);
        }
        let base = read.as_ptr();
        let rows = self.rows.as_mut();
        check()?;
        if rows.len() != next || rows.as_ptr() != base {
            return Err(Error::InvalidState);
        }
        Ok(rows)
    }

    fn retain(
        host: &'a H,
        id: usize,
        module: Module<H>,
        slot: &mut Option<&'a Module<H>>,
    ) -> Result<(), Error>
    where
        H: Modules,
    {
        if slot.is_some() {
            return Err(Error::InvalidState);
        }
        // Lending the slot can cancel the request. The stable arena
        // cannot return ownership once it accepts the module.
        running(host)?;
        let stored = module
            .retain(id, |m| host.retain(CatalogEntry(m)).map(|entry| &entry.0))
            .map_err(|error| retention_error(&error))?;
        *slot = Some(stored);
        Ok(())
    }
}

/// Keep the rollback obligation through reservation, append and arena admission.
struct ModuleAppend<'s, 'a, H: Modules> {
    entries: &'s mut Entries<'a, H>,
    next: usize,
    ordered: bool,
}

impl<H: Modules> ModuleAppend<'_, '_, H> {
    fn publish(mut self, module: Module<H>) -> Result<(), Error> {
        let host = self.entries.host;
        let id = self.entries.issued;
        self.entries.rows.reserve(self.next)?;
        self.entries.entries()?;
        seed(host, &mut self.entries.rows, None)?;
        // Keep the actual vacancy borrowed through permanent retention.
        let rows = self.entries.ordered(self.next, || running(host))?;
        let slot = rows.last_mut().ok_or(Error::InvalidState)?;
        // Failure from here leaves the prefix intact. Do not acquire a
        // second writable view or repeat the paid walk on arena refusal.
        self.ordered = true;
        Entries::retain(host, id, module, slot)?;
        self.entries.issued = self.next;
        Ok(())
    }
}

impl<H: Modules> Drop for ModuleAppend<'_, '_, H> {
    fn drop(&mut self) {
        let id = self.entries.issued;
        if id == self.next {
            return;
        }
        // A short view may hide an older image in the last position.
        // Restore the issued ordinals before discarding the suffix. A
        // destructive host cannot be repaired by truncating more images.
        // Rollback must repair the prefix even while publication is stopped.
        if !self.ordered {
            // A failed reserve may permute the issued images. Repair
            // them, but a short loan could also hide a leading vacancy.
            // Only a complete, ordered loan authorizes truncation.
            if self.entries.rows.as_ref().len() == id
                && self.entries.ordered(id, || Ok(())).is_ok()
                && self.entries.rows.as_ref().len() == id
            {
                return;
            }
            if self.entries.ordered(self.next, || Ok(())).is_err() {
                return;
            }
        }
        self.entries.rows.truncate(id);
    }
}

#[derive(Clone, Copy)]
pub enum ParseMode {
    Validate,
    Retain,
}

pub enum Parsed {
    Validated,
    Retained(usize),
    InvalidModule,
    InvalidBuiltin,
}

/// Authenticate this header, its record stream and the associated JS
/// checkpoint and stream together. The JS heap owns callback identities,
/// externrefs and the latest bytes of exposed memory buffers.
#[derive(Clone, Debug)]
pub struct Checkpoint<B = ()>(CheckpointParts, B);

impl Checkpoint {
    /// Recover authenticated metadata. The nested store checkpoint
    /// already requires the current store format.
    pub const fn from_trusted_parts(parts: CheckpointParts) -> Result<Self, SnapshotError> {
        if parts.version != SNAPSHOT_VERSION {
            return Err(SnapshotError::Version);
        }
        Ok(Self(parts, ()))
    }

    /// Authenticate both sets of metadata and streams together. A recovered
    /// handle can only refer to the JS checkpoint decoded with this header.
    pub fn from_trusted_pair(
        parts: CheckpointParts,
        js: &jillclimb::StoredCheckpoint,
    ) -> Result<Checkpoint<SavedBinding>, SnapshotError> {
        let header = Self::from_trusted_parts(parts)?;
        let binding = js.trusted_object(header.binding);
        Ok(Checkpoint(header.0, SavedBinding(binding)))
    }
}

impl<B: Copy> Checkpoint<B> {
    pub const fn into_parts(self) -> CheckpointParts {
        self.0
    }
}

impl<B> Deref for Checkpoint<B> {
    type Target = CheckpointParts;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Host metadata for one bridge, including the corresponding store.
#[derive(Clone, Debug)]
pub struct CheckpointParts {
    pub version: u32,
    pub store: wasm::Checkpoint,
    pub binding: HandleId,
    pub limits: Limits,
    pub capacity: usize,
    pub modules: usize,
    pub instances: usize,
    pub bytes: usize,
}
/// A service invoked on a live host function or regranted during restore.
/// An arbitrary guest object slot carries no such authority.
pub struct Grant {
    owner: ExtensionOwner,
    object: ServiceRoot,
    service: ExtensionId,
}

struct Output<'a, 's, H: Modules> {
    store: &'a Store<'s, H>,
    writer: &'a mut dyn SnapshotWriter,
    peer: &'a mut dyn FnMut() -> bool,
    bytes: usize,
}
impl<H: Modules> Output<'_, '_, H> {
    fn prefix(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        // The next instance read can clear a stop set by the last module
        // write. The store checks its own records after the prefix.
        self.store.check()?;
        if self.peer_cancelled() {
            return Err(Error::Cancelled.into());
        }
        self.write(record)?;
        if self.peer_cancelled() {
            return Err(Error::Cancelled.into());
        }
        self.store.check().map_err(SnapshotError::from)
    }
}

impl<H: Modules> SnapshotWriter for Output<'_, '_, H> {
    fn peer_cancelled(&mut self) -> bool {
        (self.peer)() || self.writer.peer_cancelled()
    }

    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        self.bytes = self
            .bytes
            .checked_add(record.width()?)
            .ok_or(Error::Overflow)?;
        self.writer.write(record)
    }
}

pub struct Restored<'a, H: Host, B> {
    binding: B,
    store: Store<'a, H>,
    catalog: Catalog<'a, H>,
}

/// The selected service is private to the bridge. Its raw slot in the
/// header does not grant access to the JavaScript function.
#[derive(Clone, Copy, Debug)]
pub struct SavedBinding(SavedObject);

type Bound<'a, H> = (Catalog<'a, H, Grant>, Store<'a, H>);

impl<'a, H: Modules> Restored<'a, H, SavedBinding> {
    /// The caller must authenticate the bridge and JS checkpoint together.
    pub fn trusted_rebind<J>(
        self,
        realm: &Realm<'_, J>,
        service: ExtensionId,
    ) -> Result<Bound<'a, H>, ExecutionError<J::Error>>
    where
        J: Runtime,
    {
        // Restore and regrant are separate host calls. A stopped store
        // must leave the realm's one-time service claim available for retry.
        let accept = || {
            self.store.check().map_err(|error| {
                if error == Error::Cancelled {
                    jillclimb::Fault::Cancelled
                } else {
                    jillclimb::Fault::InvalidState
                }
            })
        };
        accept()?;
        let (owner, object) = realm.claim_restored_extension(self.binding.0, service, accept)?;
        let grant = Grant {
            owner,
            object,
            service,
        };
        Ok((self.catalog.bind(grant), self.store))
    }
}

/// Headers from one capture. Authenticate them and both streams together.
pub struct SnapshotPair {
    js: jillclimb::CapturedCheckpoint,
    wasm: Checkpoint<SavedBinding>,
}

impl SnapshotPair {
    pub const fn into_parts(self) -> (jillclimb::CapturedCheckpoint, Checkpoint<SavedBinding>) {
        (self.js, self.wasm)
    }
}

#[derive(Debug)]
pub enum PairError<J, W> {
    JavaScript(jillclimb::SnapshotError<J, W>),
    Wasm(SnapshotError),
}

/// Observe the Wasm store before and after each heap writer callback.
/// A JS heap read can clear its stop before the next atom.
struct HeapWriter<'a, W> {
    check: &'a dyn Fn() -> Result<(), Error>,
    writer: &'a mut W,
}

impl<W: jillclimb::SnapshotWriter> jillclimb::SnapshotWriter for HeapWriter<'_, W> {
    type Error = HeapError<W::Error>;

    const STRUCTURE: Option<jillclimb::SnapshotStructureCallback<Self, Self::Error>> =
        Some(|output, event| {
            if let Some(report) = W::STRUCTURE {
                (output.check)().map_err(HeapError::Store)?;
                report(output.writer, event).map_err(HeapError::Codec)?;
                (output.check)().map_err(HeapError::Store)?;
            }
            Ok(())
        });

    fn write(&mut self, atom: jillclimb::Atom) -> Result<(), Self::Error> {
        (self.check)().map_err(HeapError::Store)?;
        self.writer.write(atom).map_err(HeapError::Codec)?;
        (self.check)().map_err(HeapError::Store)
    }
}

#[derive(Debug)]
enum HeapError<C> {
    Store(Error),
    Codec(C),
}

impl<C> HeapError<C> {
    fn split<J>(error: jillclimb::SnapshotError<J, Self>) -> PairError<J, C> {
        use jillclimb::SnapshotError as Heap;
        PairError::JavaScript(match error {
            Heap::Codec(Self::Store(error)) => return PairError::Wasm(error.into()),
            Heap::Codec(Self::Codec(error)) => Heap::Codec(error),
            Heap::Busy => Heap::Busy,
            Heap::Version => Heap::Version,
            Heap::Incomplete => Heap::Incomplete,
            Heap::Trailing => Heap::Trailing,
            Heap::Invalid => Heap::Invalid,
            Heap::Unbound => Heap::Unbound,
            Heap::Record(error) => Heap::Record(error),
            Heap::Fault(error) => Heap::Fault(error),
        })
    }
}

impl<C: core::fmt::Display> core::fmt::Display for HeapError<C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Store(_) => f.write_str("store stopped during heap capture"),
            Self::Codec(error) => error.fmt(f),
        }
    }
}

impl<C: core::error::Error> core::error::Error for HeapError<C> {}

/// No writer can observe an already stopped or parked store.
struct Admitted<'a, 's, 'c, H: Modules> {
    store: &'a Store<'s, H>,
    catalog: &'a Catalog<'c, H, Grant>,
}

impl<'a, 's, 'c, H: Modules> Admitted<'a, 's, 'c, H> {
    fn new(
        store: &'a Store<'s, H>,
        catalog: &'a Catalog<'c, H, Grant>,
    ) -> Result<Self, SnapshotError> {
        catalog.payer.check(store)?;
        store.check()?;
        if store.suspension_depth() != 0 {
            return Err(Error::InvalidState.into());
        }
        Ok(Self { store, catalog })
    }

    fn write(
        self,
        writer: &mut dyn SnapshotWriter,
        peer: &mut dyn FnMut() -> bool,
    ) -> Result<Checkpoint, SnapshotError> {
        let Self { store, catalog } = self;
        store.check()?;
        let mut out = Output {
            store,
            writer,
            peer,
            bytes: 0,
        };
        if out.peer_cancelled() {
            return Err(Error::Cancelled.into());
        }
        let modules = catalog.entries()?;
        for (id, m) in modules.iter().enumerate() {
            let m = m.ok_or(Error::InvalidState)?;
            if m.catalog_id() != Some(id) {
                return Err(Error::InvalidState.into());
            }
            let metadata = store.metadata_with_peer(m, || out.peer_cancelled())?;
            out.prefix(Record::Bytes(metadata.view().bytes))?;
        }
        let sources = store.sources()?;
        let instances = sources.len();
        let mut work = allowance(store.policy(), Resource::VerifyWork);
        for (bytes, id) in sources {
            work = work
                .checked_sub(1)
                .ok_or(Error::Limit(Resource::VerifyWork))?;
            let id = id.ok_or(Error::InvalidState)?;
            let image = modules
                .get(id)
                .copied()
                .flatten()
                .ok_or(Error::InvalidState)?;
            let metadata = store.metadata_with_peer(image, || out.peer_cancelled())?;
            if !core::ptr::eq(bytes, metadata.view().bytes) {
                return Err(Error::InvalidState.into());
            }
            out.prefix(Record::Count(id))?;
        }
        Ok(Checkpoint(
            CheckpointParts {
                version: SNAPSHOT_VERSION,
                store: store.snapshot(&mut out)?,
                modules: modules.len(),
                instances,
                capacity: catalog.capacity(),
                limits: catalog.limits,
                binding: catalog.grant.object.key().id(),
                bytes: out.bytes,
            },
            (),
        ))
    }
}

/// A foreign realm cannot authorize either writer. Only a fresh capture
/// includes the store's current externrefs and exposed memory mirrors.
pub fn save_pair<H, J, W>(
    store: &Store<'_, H>,
    catalog: &Catalog<'_, H, Grant>,
    realm: &Realm<'_, J>,
    heap: &mut W,
    writer: &mut impl SnapshotWriter,
) -> Result<SnapshotPair, PairError<J::Error, W::Error>>
where
    H: Modules,
    J: Runtime,
    W: jillclimb::SnapshotWriter,
{
    match realm.extension_owner() {
        Ok(owner) if owner == catalog.grant.owner => {}
        Err(ExecutionError::Busy) => {
            return Err(PairError::JavaScript(jillclimb::SnapshotError::Busy));
        }
        _ => return Err(PairError::Wasm(SnapshotError::Identity)),
    }
    let admitted = Admitted::new(store, catalog).map_err(PairError::Wasm)?;
    let mut heap = HeapWriter {
        check: &|| admitted.store.check(),
        writer: heap,
    };
    let mut capture = realm
        .snapshot_for_peer(
            &mut heap,
            admitted.catalog.grant.owner,
            admitted.catalog.grant.object,
        )
        .map_err(HeapError::split)?;
    let result = admitted.write(writer, &mut || capture.cancelled());
    let (js, selected) = capture
        .finish()
        .map_err(|fault| PairError::JavaScript(fault.into()))?;
    let header = result.map_err(PairError::Wasm)?;
    Ok(SnapshotPair {
        js,
        wasm: Checkpoint(header.0, SavedBinding(selected)),
    })
}

pub fn save<H>(
    store: &Store<'_, H>,
    catalog: &Catalog<'_, H, Grant>,
    writer: &mut impl SnapshotWriter,
) -> Result<Checkpoint, SnapshotError>
where
    H: Modules,
{
    Admitted::new(store, catalog)?.write(writer, &mut || false)
}

pub async fn restore<'a, H, B>(
    storage: &'a mut RestoreCatalog<'_, H>,
    policy: Policy,
    mut limits: Limits,
    saved: &Checkpoint<B>,
    reader: &mut impl SnapshotReader,
) -> Result<Restored<'a, H, B>, SnapshotError>
where
    H: RestoreModules,
    B: Copy,
{
    let host = storage.host;
    running(host)?;
    *storage = RestoreCatalog::new(host);
    running(host)?;
    let mut import = wasm::StoreImport::new(host, policy, &saved.store)?;
    if import.policy().limit(Resource::Modules) < Limit::Finite(saved.instances) {
        return Err(Error::Limit(Resource::Modules).into());
    }
    limits.bytes = limits.bytes.min(saved.limits.bytes);
    limits.work = limits.work.min(saved.limits.work);
    let mut prefix = saved
        .bytes
        .checked_sub(saved.store.bytes)
        .ok_or(SnapshotError::Identity)?;
    let records = saved
        .modules
        .checked_add(saved.instances)
        .ok_or(Error::Overflow)?;
    // Each record has an eight-byte length or index. The remaining
    // prefix is source code, including a Wasm header for every image.
    let source = records
        .checked_mul(8)
        .filter(|&n| n <= saved.store.memory)
        .and_then(|n| prefix.checked_sub(n))
        .ok_or(SnapshotError::Identity)?;
    if saved.modules.checked_mul(8).is_none_or(|n| n > source) {
        return Err(SnapshotError::Identity);
    }
    let mut retained = saved
        .capacity
        .checked_mul(size_of::<Value>())
        .ok_or(Error::Overflow)?;
    // Bound both arrays before reserving any module slots.
    if size_of::<Option<Module<H>>>()
        .checked_add(size_of::<Option<&Module<H>>>())
        .and_then(|size| size.checked_mul(saved.modules))
        .and_then(|bytes| bytes.checked_add(source))
        .and_then(|bytes| bytes.checked_add(retained))
        .is_none_or(|bytes| bytes > saved.store.memory)
    {
        return Err(SnapshotError::Identity);
    }
    // Parsing costs at least one unit per byte. Refuse an impossible
    // restore before seeding both arrays or consuming the first record.
    if import.policy().limit(Resource::VerifyWork) < Limit::Finite(source) {
        return Err(Error::Limit(Resource::VerifyWork).into());
    }
    let lease = host.reserve_modules(saved.modules)?;
    running(host)?;
    let mut images = host.buffer();
    running(host)?;
    images.reserve(saved.modules).map_err(Error::from)?;
    running(host)?;
    for _ in 0..saved.modules {
        seed(host, &mut images, None)?;
    }
    let mut entries = Entries::new(host);
    running(host)?;
    entries.rows.reserve(saved.modules).map_err(Error::from)?;
    running(host)?;
    if !entries.rows.as_ref().is_empty() {
        return Err(Error::InvalidState.into());
    }
    // Admit every slot before retaining code. A later host append could
    // otherwise permute earlier handles, including unused modules that
    // instance validation would never inspect.
    for _ in 0..saved.modules {
        seed(host, &mut entries.rows, None)?;
    }
    let slots = entries.slots(saved.modules, || running(host))?;
    // Keep every image borrowed through insertion and store admission.
    // No later append can replay or reorder a previously assigned image.
    let images = storage.images.insert(images).as_mut();
    running(host)?;
    if images.len() != saved.modules {
        return Err(Error::InvalidState.into());
    }
    for (id, (slot, image)) in (0..saved.modules).zip(slots.iter_mut().zip(images)) {
        if slot.is_some() || image.is_some() {
            return Err(Error::InvalidState.into());
        }
        let Record::Bytes(bytes) = next(host, reader, &mut prefix)? else {
            return Err(SnapshotError::Identity);
        };
        let mut remaining = limits;
        let m = import.parse(bytes, &mut remaining).map_err(parse_error)?;
        retained = retained
            .checked_add(module_size::<H>(limits, remaining)?)
            .ok_or(Error::Overflow)?;
        if retained > saved.store.memory {
            return Err(SnapshotError::Identity);
        }
        let stored = m
            .retain(id, |module| Ok(&*image.insert(module)))
            .map_err(|error| retention_error(&error))?;
        *slot = Some(stored);
        running(host)?;
    }
    entries.issued = saved.modules;
    let mut ordered = host.buffer();
    running(host)?;
    ordered.reserve(saved.instances).map_err(Error::from)?;
    running(host)?;
    if !ordered.as_ref().is_empty() {
        return Err(Error::InvalidState.into());
    }
    running(host)?;
    let mut read_module = || -> Result<_, SnapshotError> {
        let Record::Count(id) = next(host, reader, &mut prefix)? else {
            return Err(SnapshotError::Identity);
        };
        if id >= saved.modules {
            return Err(SnapshotError::Identity);
        }
        Ok(entries.module(id)?)
    };
    // A later append may reorder earlier references. Equal binaries make
    // that invisible to store import. Populate and consume one borrowed
    // slice so the host cannot move any assigned instance positions.
    let sources: &[&Module<H>] = if saved.instances == 0 {
        &[]
    } else {
        let first = read_module()?;
        for _ in 0..saved.instances {
            seed(host, &mut ordered, first)?;
        }
        let rows = ordered.as_mut();
        running(host)?;
        if rows.len() != saved.instances {
            return Err(Error::InvalidState.into());
        }
        let (head, tail) = rows.split_first_mut().ok_or(Error::InvalidState)?;
        *head = first;
        for row in tail {
            *row = read_module()?;
        }
        rows
    };
    if prefix != 0 {
        return Err(SnapshotError::Identity);
    }
    // Store host keys address only guest callbacks in the paired JS heap.
    // The JS service remains revoked until the embedder explicitly rebinds.
    let (store, payer) = pin!(import.finish(sources, reader, |_, _, _, key| Some(key))).await?;
    if retained != store.retained() {
        return Err(SnapshotError::Identity);
    }
    // The host can cancel both when reclaiming the ordering scratch and
    // when supplying the operand buffer. Finish both before the final check.
    drop(ordered);
    running(host)?;
    let mut buffer = host.buffer();
    running(host)?;
    buffer.reserve(saved.capacity).map_err(Error::from)?;
    running(host)?;
    let catalog = Catalog {
        grant: (),
        payer,
        limits,
        modules: Some(entries),
        buffer,
        capacity: saved.capacity,
    };
    // Failure or a dropped restore returns the local lease. Keep it only
    // after the store and its operand buffer have both been admitted.
    storage.lease = Some(lease);
    Ok(Restored {
        store,
        catalog,
        binding: saved.1,
    })
}

const fn retention_error(error: &module::RetentionError<Error>) -> Error {
    match error {
        module::RetentionError::Host(error) => *error,
        module::RetentionError::Exhausted => Error::Overflow,
        module::RetentionError::Mismatch => Error::InvalidState,
    }
}

fn running(host: &impl Host) -> Result<(), Error> {
    if host.cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
}

// Acquiring the writer, calling it and lending the initialized rows are
// separate host callbacks. Each can clear a stop from the previous one.
// Leave truncation to ModuleAppend, which must first recover issued handles.
fn seed<T>(host: &impl Host, rows: &mut impl Buffer<T>, item: T) -> Result<(), Error> {
    running(host)?;
    let write = rows.vacant()?;
    running(host)?;
    write(item);
    running(host)
}

fn module_size<H>(budget: Limits, remaining: Limits) -> Result<usize, Error>
where
    H: Host,
{
    budget
        .bytes
        .checked_sub(remaining.bytes)
        // A live image must also pay for its slot after restore.
        .and_then(|n| n.checked_add(size_of::<Option<Module<H>>>()))
        .and_then(|n| n.checked_add(size_of::<Option<&Module<H>>>()))
        .ok_or(Error::Overflow)
}

const fn allowance(policy: &Policy, resource: Resource) -> usize {
    match policy.limit(resource) {
        Limit::Finite(n) => n,
        Limit::Unlimited => usize::MAX,
    }
}

fn next<'s>(
    host: &impl Host,
    reader: &'s mut impl SnapshotReader,
    left: &mut usize,
) -> Result<Record<'s>, SnapshotError> {
    running(host)?;
    let record = reader.read()?.ok_or(SnapshotError::Identity)?;
    running(host)?;
    *left = left
        .checked_sub(record.width()?)
        .ok_or(SnapshotError::Identity)?;
    Ok(record)
}

const fn parse_error(e: ParseError) -> SnapshotError {
    SnapshotError::Runtime(match e {
        ParseError::Invalid | ParseError::Malformed => return SnapshotError::Identity,
        ParseError::Disallowed => Error::Limit(Resource::Modules),
        ParseError::Allocation => Error::Allocation,
        ParseError::Capacity => Error::Overflow,
        ParseError::Limit => Error::Limit(Resource::VerifyWork),
        ParseError::Cancelled => Error::Cancelled,
    })
}

/// Reject impossible reference kinds before publishing external wrappers.
/// Store admission still checks live addresses and defined subtypes.
fn accepts_projection(
    types: &[module::Type],
    expected: module::RefType,
    reference: wasm::Reference,
) -> Result<bool, Error> {
    use module::HeapType as T;
    use wasm::{EqRef, Reference};
    let ty = if let T::Type(i) = expected.heap {
        let index = jillclimb_extension_operands::index(i)?;
        match types.get(index).ok_or(Error::InvalidState)?.kind {
            module::Composite::Func { .. } => T::Func,
            module::Composite::Array(_) => T::Array,
            module::Composite::Struct(_) => T::Struct,
        }
    } else {
        expected.heap
    };
    Ok(match reference {
        Reference::Null => expected.nullable,
        Reference::Extern(_) | Reference::InternalExtern(_) => matches!(ty, T::Extern),
        Reference::Func(_) => matches!(ty, T::Func),
        Reference::Exn(_) => matches!(ty, T::Exn),
        Reference::Host(_) => matches!(ty, T::Any),
        Reference::Eq(EqRef::I31(_)) => matches!(ty, T::I31 | T::Eq | T::Any),
        Reference::Eq(EqRef::Array(_)) => matches!(ty, T::Array | T::Eq | T::Any),
        Reference::Eq(EqRef::Struct(_)) => matches!(ty, T::Struct | T::Eq | T::Any),
    })
}
