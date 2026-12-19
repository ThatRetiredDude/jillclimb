//! Save the module catalog in JavaScript handle order, then the Wasm store.
//! Capture both interpreters together between top-level executions.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::size_of;
use core::pin::pin;

use jillclimb::HandleId;
use willclimb::{
    self as wasm, Buffer, Error, Host, Limit, Limits, Module, ParseError, Policy, Record, Resource,
    SnapshotError, SnapshotReader, SnapshotWriter, Store, Value, module,
};

// Version 10 stores native methods and their private contexts in the paired JS heap.
// Method IDs and the layout of these records are part of this format.
pub const SNAPSHOT_VERSION: u32 = 10;

/// Fallible, in-memory storage for immutable modules. References must
/// remain stable until the store is dropped. No I/O.
pub trait Modules: Host + Sized {
    fn retain(&self, module: Module<Self>) -> Result<&Module<Self>, Error>;
}

/// Admit a complete restored catalog under the same host limits as live
/// compilation. Dropping the lease returns its slots. Do not publish code
/// or hold a lock across the lifetime of the lease.
pub trait RestoreModules: Host + Sized {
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
    images: H::Buffer<Module<H>>,
    lease: Option<H::Lease<'h>>,
}

impl<'h, H: RestoreModules> RestoreCatalog<'h, H> {
    pub fn new(host: &'h H) -> Self {
        Self {
            host,
            images: host.buffer(),
            lease: None,
        }
    }
}

/// Authenticate this header, its record stream and the associated JS
/// checkpoint and stream together. The JS heap owns callback identities,
/// externrefs and the latest bytes of exposed memory buffers.
#[derive(Clone, Debug)]
pub struct Checkpoint {
    pub version: u32,
    pub store: wasm::Checkpoint,
    pub binding: HandleId,
    pub limits: Limits,
    pub capacity: usize,
    pub modules: usize,
    pub instances: usize,
    pub bytes: usize,
}

struct Output<'a, W> {
    writer: &'a mut W,
    bytes: usize,
}
impl<W: SnapshotWriter> SnapshotWriter for Output<'_, W> {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        self.bytes = self
            .bytes
            .checked_add(record.width()?)
            .ok_or(Error::Overflow)?;
        self.writer.write(record)
    }
}

pub struct Restored<'a, H: RestoreModules> {
    pub host: &'a H,
    pub inputs: H::Buffer<Value>,
    pub store: Store<'a, H>,
    pub modules: H::Buffer<&'a Module<H>>,
    pub limits: Limits,
}

pub fn save<H>(
    store: &Store<'_, H>,
    modules: &[&Module<H>],
    binding: HandleId,
    capacity: usize,
    limits: Limits,
    writer: &mut impl SnapshotWriter,
) -> Result<Checkpoint, SnapshotError>
where
    H: Modules,
{
    let mut out = Output { writer, bytes: 0 };
    for m in modules {
        out.write(Record::Bytes(m.view().bytes))?;
    }
    let sources = store.sources();
    let instances = sources.len();
    let mut work = allowance(store.policy(), Resource::VerifyWork);
    for (bytes, id) in sources.zip(store.catalog_ids()) {
        work = work
            .checked_sub(1)
            .ok_or(Error::Limit(Resource::VerifyWork))?;
        let id = id.ok_or(Error::InvalidState)?;
        let image = modules.get(id).ok_or(Error::InvalidState)?;
        if !core::ptr::eq(bytes, image.view().bytes) {
            return Err(Error::InvalidState.into());
        }
        out.write(Record::Count(id))?;
    }
    Ok(Checkpoint {
        version: SNAPSHOT_VERSION,
        store: store.snapshot(&mut out)?,
        modules: modules.len(),
        instances,
        capacity,
        limits,
        binding,
        bytes: out.bytes,
    })
}

pub async fn restore<'a, H>(
    catalog: &'a mut RestoreCatalog<'_, H>,
    mut policy: Policy,
    mut limits: Limits,
    saved: &Checkpoint,
    reader: &mut impl SnapshotReader,
) -> Result<Restored<'a, H>, SnapshotError>
where
    H: RestoreModules,
{
    let host = catalog.host;
    *catalog = RestoreCatalog::new(host);
    if saved.version != SNAPSHOT_VERSION || saved.store.version != wasm::SNAPSHOT_VERSION {
        return Err(SnapshotError::Version);
    }
    for &r in Resource::ALL {
        policy.set(r, policy.limit(r).min(saved.store.policy.limit(r)));
    }
    for (r, n) in [
        (Resource::Modules, saved.instances),
        (Resource::Fuel, saved.store.fuel),
        (Resource::MemoryBytes, saved.store.memory),
    ] {
        if policy.limit(r) < Limit::Finite(n) {
            return Err(Error::Limit(r).into());
        }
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
    if records
        .checked_mul(8)
        .is_none_or(|n| n > prefix || n > saved.store.memory)
    {
        return Err(SnapshotError::Identity);
    }
    let mut retained = saved
        .capacity
        .checked_mul(size_of::<Value>())
        .ok_or(Error::Overflow)?;
    // Bound the whole image array before allocating any of its headers.
    if saved
        .modules
        .checked_mul(size_of::<Module<H>>())
        .and_then(|bytes| bytes.checked_add(retained))
        .is_none_or(|bytes| bytes > saved.store.memory)
    {
        return Err(SnapshotError::Identity);
    }
    let lease = host.reserve_modules(saved.modules)?;
    let mut images = host.buffer();
    images.reserve(saved.modules).map_err(Error::from)?;
    let mut work = allowance(&policy, Resource::VerifyWork);
    for id in 0..saved.modules {
        let Record::Bytes(bytes) = next(host, reader, &mut prefix)? else {
            return Err(SnapshotError::Identity);
        };
        let budget = Limits {
            work: limits.work.min(work),
            bytes: limits.bytes,
        };
        let mut remaining = budget;
        let m = module::parse_metered(host, bytes, &mut remaining, &module::Layout::default())
            .map_err(parse_error)?;
        work = work
            .checked_sub(
                budget
                    .work
                    .checked_sub(remaining.work)
                    .ok_or(Error::InvalidState)?,
            )
            .ok_or(Error::InvalidState)?;
        retained = retained
            .checked_add(module_size::<H>(budget, remaining)?)
            .ok_or(Error::Overflow)?;
        if retained > saved.store.memory {
            return Err(SnapshotError::Identity);
        }
        images.push(m.with_catalog_id(id)).map_err(Error::from)?;
    }
    let mut inputs = host.buffer();
    inputs.reserve(saved.capacity).map_err(Error::from)?;
    let mut modules = host.buffer();
    modules.reserve(saved.modules).map_err(Error::from)?;
    catalog.images = images;
    for image in catalog.images.as_ref() {
        modules.push(image).map_err(Error::from)?;
    }
    let mut ordered = host.buffer();
    ordered.reserve(saved.instances).map_err(Error::from)?;
    for _ in 0..saved.instances {
        let Record::Count(id) = next(host, reader, &mut prefix)? else {
            return Err(SnapshotError::Identity);
        };
        ordered
            .push(*modules.as_ref().get(id).ok_or(SnapshotError::Identity)?)
            .map_err(Error::from)?;
    }
    if prefix != 0 {
        return Err(SnapshotError::Identity);
    }
    // Store host keys address only guest callbacks in the paired JS heap.
    // The JS service remains revoked until the embedder explicitly rebinds.
    let store = pin!(Store::restore(
        host,
        policy,
        &saved.store,
        ordered.as_ref(),
        reader,
        |_, _, _, key| Some(key)
    ))
    .await?;
    if retained != store.retained() {
        return Err(SnapshotError::Identity);
    }
    // Commit only after every fallible step. A dropped future or failed
    // store restore releases the local lease without publishing a module.
    catalog.lease = Some(lease);
    Ok(Restored {
        host,
        inputs,
        store,
        modules,
        limits,
    })
}

pub fn module_size<H>(budget: Limits, remaining: Limits) -> Result<usize, Error>
where
    H: Host,
{
    budget
        .bytes
        .checked_sub(remaining.bytes)
        .and_then(|n| n.checked_add(size_of::<Module<H>>()))
        .and_then(|n| n.checked_add(size_of::<&Module<H>>()))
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
    if host.cancelled() {
        return Err(Error::Cancelled.into());
    }
    let record = reader.read()?.ok_or(SnapshotError::Identity)?;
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
