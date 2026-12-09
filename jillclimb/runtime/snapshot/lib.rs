//! Typed, format-independent snapshot streams. The checkpoint is trusted
//! embedder state. It must never be reconstructed from untrusted guest data.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;

use jillclimb_code_history::CodeMigrationError;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource, Stop};
use jillclimb_snapshot_layout::Ledger;
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

pub use jillclimb_snapshot_layout::{LayoutError, Store, WriterLayout};
pub use jillclimb_snapshot_schema::{
    MigrationError, MigrationIssue, RealmSchema, RecordStep, Section, SnapshotAnchor,
    SnapshotOrigin, SnapshotRevision, SnapshotVersion,
};

/// A codec must bound its own encoded size and work. Discard partial output
/// unless export returns a checkpoint.
pub trait Writer {
    type Error: Error + 'static;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error>;
}

/// Return `None` only at the end of the stream. A partial encoded field
/// must produce a codec error. The codec is responsible for framing.
pub trait Reader: Send {
    type Error: Error + 'static;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error>;
}

/// Host-controlled authorization for restoring a specific snapshot. Keep it
/// with the snapshot in trusted storage. Applications preventing forks or
/// rollback must separately control which checkpoints can still be used.
#[derive(Debug)]
pub struct Checkpoint {
    budget: Budget,
    bytes: usize,
    origin: SnapshotOrigin,
    layout: WriterLayout,
}

impl Checkpoint {
    /// Recover metadata from trusted storage. This authorizes the policy and
    /// spent counters in `budget`. Recorded frames must all belong to idle
    /// suspensions. Never pass counters from the guest stream.
    pub fn from_trusted_parts<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: Host,
    {
        Self::from_live_parts(host, budget, bytes, RealmSchema::Standard)
    }

    /// Recover a live schema and all counters from trusted metadata bound
    /// to the complete image. Guest fields cannot select this schema.
    pub fn from_live_parts<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
        schema: RealmSchema,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: Host,
    {
        budget.status()?;
        if budget.used(Resource::HostOperations) != 0 {
            return Err(Fault::InvalidState);
        }
        let mut saved = Budget::new(budget.policy());
        for &resource in Resource::ALL {
            saved.charge(host, resource, budget.used(resource))?;
        }
        Ok(Self {
            budget: saved,
            bytes,
            origin: SnapshotOrigin::live(schema),
            layout: WriterLayout::empty(),
        })
    }

    /// Recover authenticated historical metadata. The embedder binds the
    /// writer, its Rust element widths, the policy and the complete image.
    /// Never derive these authorizations from the guest stream.
    pub fn from_historical_parts<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
        origin: SnapshotOrigin,
        layout: WriterLayout,
    ) -> Result<Self, SnapshotError<H::Error, Infallible>>
    where
        H: Host,
    {
        let key = origin.key().ok_or(MigrationError::UnknownWriter)?;
        match key.anchor() {
            SnapshotAnchor::Original => {}
            // TODO(anp) Admit additional writers only once all section readers
            // use the qualified history and check the corresponding layouts.
            SnapshotAnchor::Realms
            | SnapshotAnchor::Threaded
            | SnapshotAnchor::Stack
            | SnapshotAnchor::Integrated => {
                return Err(MigrationError::Incompatible {
                    section: Section::Realm,
                    from: key.version(),
                }
                .into());
            }
        }
        let mut saved = Self::from_trusted_parts(host, budget, bytes)?;
        saved.origin = origin;
        saved.layout = layout;
        Ok(saved)
    }

    pub const fn origin(&self) -> SnapshotOrigin {
        self.origin
    }

    /// Includes cumulative consumption. Live resources are charged again
    /// against actual storage and queue lengths during restore.
    pub const fn budget(&self) -> &Budget {
        &self.budget
    }

    /// Sum of logical field widths, independent of the embedder's encoding.
    pub const fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Unsigned fields in the guest stream. Numbers use their binary64 bits
/// and string units preserve unpaired UTF-16 surrogates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atom {
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
}

impl Atom {
    const fn width(self) -> usize {
        match self {
            Self::U8(_) => 1,
            Self::U16(_) => 2,
            Self::U32(_) => 4,
            Self::U64(_) => 8,
        }
    }
}

pub struct Encoder<'a, H, W> {
    host: &'a H,
    writer: &'a mut W,
    live: &'a Budget,
    meter: Budget,
    schema: RealmSchema,
}

impl<'a, H: Host, W: Writer> Encoder<'a, H, W> {
    pub fn new(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        version: u32,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::with_suspensions(host, writer, live, version, 0)
    }

    /// The realm holds its exclusive lease and accounts for every live
    /// frame in the suspension table. Active host calls still block export.
    pub fn with_suspensions(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        version: u32,
        parked: usize,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::open(host, writer, live, parked, RealmSchema::Standard, version)
    }

    /// Frame a realm with the same typed schema that will be bound
    /// to the resulting checkpoint.
    pub fn realm(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        parked: usize,
        schema: RealmSchema,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::open(
            host,
            writer,
            live,
            parked,
            schema,
            schema.version().number(),
        )
    }

    fn open(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        parked: usize,
        schema: RealmSchema,
        version: u32,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        live.status()?;
        if live.used(Resource::Frames) != parked || live.used(Resource::HostOperations) != 0 {
            return Err(SnapshotError::Busy);
        }
        let mut stream = Self {
            host,
            writer,
            meter: Budget::new(live.policy()),
            live,
            schema,
        };
        stream.u32(version)?;
        Ok(stream)
    }

    pub const fn schema(&self) -> RealmSchema {
        self.schema
    }

    pub fn finish(mut self) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>> {
        self.meter.check(self.host)?;
        let bytes = self.meter.used(Resource::SnapshotBytes);
        Ok(Checkpoint::from_live_parts(
            self.host,
            self.live,
            bytes,
            self.schema,
        )?)
    }

    /// Charge traversal that does not emit fields.
    pub fn work(&mut self, units: usize) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.meter
            .charge(self.host, Resource::SnapshotWork, units)?;
        Ok(())
    }

    fn write(&mut self, atom: Atom) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.work(1)?;
        self.meter
            .charge(self.host, Resource::SnapshotBytes, atom.width())?;
        self.writer.write(atom).map_err(SnapshotError::Codec)
    }

    pub fn u8(&mut self, n: u8) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.write(Atom::U8(n))
    }

    pub fn u16(&mut self, n: u16) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.write(Atom::U16(n))
    }

    pub fn u32(&mut self, n: u32) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.write(Atom::U32(n))
    }

    pub fn u64(&mut self, n: u64) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.write(Atom::U64(n))
    }

    pub fn flag(&mut self, flag: bool) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.u8(u8::from(flag))
    }

    pub fn size(&mut self, size: usize) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.u64(u64::try_from(size).map_err(|_| Fault::Overflow)?)
    }

    pub fn value(&mut self, value: Value) -> Result<(), SnapshotError<H::Error, W::Error>> {
        let (tag, index) = match value {
            Value::Undefined => return self.u8(0),
            Value::Null => return self.u8(1),
            Value::Boolean(false) => return self.u8(2),
            Value::Boolean(true) => return self.u8(3),
            Value::Number(number) => {
                self.u8(4)?;
                return self.u64(number.to_bits());
            }
            Value::String(id) => (5, id.index()),
            Value::Object(id) => (6, id.index()),
            Value::Symbol(id) => (7, id.index()),
            Value::BigInt(id) => (8, id.index()),
        };
        self.u8(tag)?;
        self.u32(index)
    }
}

pub struct Decoder<'a, H, R> {
    host: &'a H,
    reader: &'a mut R,
    meter: Budget,
    remaining: usize,
    checkpoint: &'a Checkpoint,
    memory: Ledger<'a>,
}

impl<'a, H: Host, R: Reader> Decoder<'a, H, R> {
    /// The returned budget belongs to the new, still isolated instance.
    /// Check the complete logical size before reading or reserving storage.
    pub fn new(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
        version: u32,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        if let Some(schema @ RealmSchema::RelocatedIntl) = checkpoint.origin.schema() {
            return Err(schema
                .error(Section::Realm, MigrationIssue::WriterMismatch)
                .into());
        }
        if checkpoint.origin.writer().is_some() {
            return Err(MigrationError::Incompatible {
                section: Section::Realm,
                from: checkpoint.origin.version(),
            }
            .into());
        }
        Self::open(host, reader, checkpoint, ceiling, version)
    }

    /// Admit the exact realm schema authorized by the checkpoint. Section
    /// readers still have to upgrade and validate every historical record.
    pub fn realm(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        Self::open(
            host,
            reader,
            checkpoint,
            ceiling,
            checkpoint.origin.version().number(),
        )
    }

    fn open(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
        version: u32,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        let budget = inherit(host, &checkpoint.budget, ceiling)?;
        let mut meter = Budget::new(budget.policy());
        meter.spend(host, Resource::SnapshotBytes, checkpoint.bytes)?;
        let mut stream = Self {
            host,
            reader,
            meter,
            remaining: checkpoint.bytes,
            checkpoint,
            memory: Ledger::new(
                &checkpoint.layout,
                checkpoint.budget.used(Resource::MemoryBytes),
            ),
        };
        match stream.fields(|fields| fields.check_header(version)) {
            Ok(()) => Ok((stream, budget)),
            Err(error) => Err(error),
        }
    }

    pub fn finish(mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::check_end)
    }

    /// Keep the original work meter live while installing derived links
    /// after the guest stream and all old references have been checked.
    pub fn finish_with(
        mut self,
        install: impl FnOnce(Completion<'_, H>) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::check_end)?;
        let result = install(Completion {
            origin: self.origin(),
            traversal: self.traversal(),
        });
        self.meter.status()?;
        result?;
        self.meter.check(self.host)?;
        Ok(())
    }

    /// Check minimum payload lengths before requesting host buffers.
    pub const fn require_remaining(
        &self,
        bytes: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if bytes > self.remaining {
            return Err(SnapshotError::Incomplete);
        }
        Ok(())
    }

    /// Usage recorded by the trusted checkpoint. A restored section must
    /// charge the destination budget for its actual live records.
    pub const fn expected(&self, resource: Resource) -> usize {
        self.checkpoint.budget.used(resource)
    }

    /// Layout authorized by the embedder, independent of custom framing.
    pub const fn origin(&self) -> SnapshotOrigin {
        self.checkpoint.origin()
    }

    /// Bound untrusted retained capacities by the original allocation, even
    /// when the host disables optional quotas. The realm must still reserve
    /// actual storage under the new policy.
    pub fn require_memory(
        &self,
        budget: &Budget,
        additional: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if let Some(at) = self.origin().writer() {
            // A section must identify historical storage explicitly using
            // require_store or require_bytes. Unported readers fail closed.
            if additional == 0 {
                return Ok(());
            }
            return Err(MigrationError::Record {
                section: Section::Realm,
                at,
                issue: MigrationIssue::Schema,
            }
            .into());
        }
        let total = budget
            .used(Resource::MemoryBytes)
            .checked_add(additional)
            .ok_or(SnapshotRecordError::Size)?;
        if total > self.expected(Resource::MemoryBytes) {
            return Err(SnapshotRecordError::Usage(Resource::MemoryBytes).into());
        }
        Ok(())
    }

    /// Preflight typed retained storage before the host is asked to supply it.
    /// Only a checked local upgrade may derive a different receiving capacity.
    pub fn require_store<T>(
        &mut self,
        budget: &Budget,
        store: Store,
        old_count: usize,
        new_count: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.require_store_with_bytes::<T>(budget, store, old_count, new_count, 0)
    }

    /// Check a typed store and an unchanged byte extent before allocating
    /// either. Historical accounting admits both extents or neither.
    /// The caller must still reserve both buffers under the live budget.
    pub fn require_store_with_bytes<T>(
        &mut self,
        budget: &Budget,
        store: Store,
        old_count: usize,
        new_count: usize,
        fixed_bytes: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if let Some(at) = self.origin().writer() {
            self.work(if fixed_bytes == 0 { 1 } else { 2 })?;
            self.memory
                .store_with_bytes::<T>(store, old_count, new_count, fixed_bytes)
                .map_err(|cause| MigrationError::Layout { at, cause })?;
        } else {
            if old_count != new_count {
                return Err(SnapshotRecordError::Usage(Resource::MemoryBytes).into());
            }
            let bytes = new_count
                .checked_mul(size_of::<T>())
                .and_then(|n| n.checked_add(fixed_bytes))
                .ok_or(SnapshotRecordError::Size)?;
            self.require_memory(budget, bytes)?;
        }
        Ok(())
    }

    /// Preflight packed data with host-independent element widths.
    pub fn require_bytes(
        &mut self,
        budget: &Budget,
        original: usize,
        current: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if let Some(at) = self.origin().writer() {
            self.work(1)?;
            self.memory
                .bytes(original, current)
                .map_err(|cause| MigrationError::Layout { at, cause })?;
        } else {
            if original != current {
                return Err(SnapshotRecordError::Usage(Resource::MemoryBytes).into());
            }
            self.require_memory(budget, current)?;
        }
        Ok(())
    }

    /// Compare every live and cumulative resource before exposing a realm.
    /// Only retained memory can change when local representations change.
    pub fn reconcile(&mut self, budget: &Budget) -> Result<(), SnapshotError<H::Error, R::Error>> {
        for &resource in Resource::ALL {
            let actual = budget.used(resource);
            if resource == Resource::MemoryBytes
                && let Some(at) = self.origin().writer()
            {
                self.work(1)?;
                self.memory
                    .reconcile(actual)
                    .map_err(|cause| MigrationError::Layout { at, cause })?;
            } else if actual != self.expected(resource) {
                return Err(SnapshotRecordError::Usage(resource).into());
            }
        }
        Ok(())
    }

    /// Charge work such as checking references and traversing chains.
    pub fn work(&mut self, units: usize) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.traversal().spend(units)?;
        Ok(())
    }

    /// Lend only the work meter to synchronous validation.
    pub const fn traversal(&mut self) -> Traversal<'_, H> {
        Traversal {
            host: self.host,
            meter: &mut self.meter,
        }
    }

    /// Poll the storage reservation after releasing scratch, then pass its
    /// result here. Both meters keep their stops. A terminal decoder error
    /// during traversal precedes a cancellation observed during cleanup.
    pub fn after_cleanup(&self, cleanup: Result<(), Stop>) -> Result<(), Fault<H::Error>> {
        self.meter.status()?;
        cleanup.map_err(Stop::fault)
    }

    /// Borrow the remaining traversal allowance for a verifier with its
    /// own work meter. The verifier must cap work before doing it.
    pub fn defer_work(&mut self) -> Result<DeferredWork<'_, H>, Fault<H::Error>> {
        self.meter.check(self.host)?;
        Ok(DeferredWork {
            meter: &mut self.meter,
            host: self.host,
            complete: false,
        })
    }

    /// Decode one record without carrying host or codec payloads through
    /// its nested field readers. The first codec failure stays here until
    /// the record returns, even if a callback ignores the failure.
    pub fn fields<'s, T>(
        &'s mut self,
        read: impl FnOnce(&mut Fields<'s, H, R>) -> Result<T, FieldError>,
    ) -> Result<T, SnapshotError<H::Error, R::Error>> {
        let mut fields = Fields {
            origin: self.origin(),
            reader: self.reader,
            remaining: &mut self.remaining,
            traversal: Traversal {
                host: self.host,
                meter: &mut self.meter,
            },
            codec: None,
        };
        let result = read(&mut fields);
        if let Some(error) = fields.codec {
            return Err(SnapshotError::Codec(error));
        }
        result.map_err(FieldError::widen)
    }

    pub fn u8(&mut self) -> Result<u8, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::u8)
    }

    pub fn u16(&mut self) -> Result<u16, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::u16)
    }

    pub fn u32(&mut self) -> Result<u32, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::u32)
    }

    pub fn u64(&mut self) -> Result<u64, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::u64)
    }

    pub fn flag(&mut self) -> Result<bool, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::flag)
    }

    pub fn size(&mut self) -> Result<usize, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::size)
    }

    /// Handles returned here are unresolved. Check their bounds and slot
    /// kinds before making the restored instance available to the embedder.
    pub fn value(&mut self) -> Result<Value, SnapshotError<H::Error, R::Error>> {
        self.fields(Fields::value)
    }
}

/// A single synchronous read borrows the stream and its work meter.
/// Nested parsers borrow this view even when the codec error is large.
pub struct Fields<'a, H, R: Reader> {
    origin: SnapshotOrigin,
    reader: &'a mut R,
    remaining: &'a mut usize,
    traversal: Traversal<'a, H>,
    codec: Option<R::Error>,
}

impl<H: Host, R: Reader> Fields<'_, H, R> {
    pub const fn origin(&self) -> SnapshotOrigin {
        self.origin
    }

    pub fn work(&mut self, units: usize) -> Result<(), FieldError> {
        self.traversal.spend(units)?;
        Ok(())
    }

    fn check_header(&mut self, version: u32) -> Result<(), FieldError> {
        let header = self.u32()?;
        let origin = self.origin();
        if origin.writer().is_some() {
            origin.check_header(header)?;
            let mut from = origin.version();
            while from != SnapshotOrigin::CURRENT.version() {
                self.work(1)?;
                from = from.next().ok_or(MigrationError::Incompatible {
                    section: Section::Realm,
                    from,
                })?;
            }
        } else if header != version {
            if let Some(schema @ RealmSchema::RelocatedIntl) = origin.schema() {
                return Err(schema
                    .error(Section::Realm, MigrationIssue::WriterMismatch)
                    .into());
            }
            return Err(SnapshotError::Version);
        }
        Ok(())
    }

    fn check_end(&mut self) -> Result<(), FieldError> {
        self.traversal.meter.poll(self.traversal.host)?;
        if *self.remaining != 0 {
            return Err(SnapshotError::Incomplete);
        }
        if self.next_atom()?.is_some() {
            return Err(SnapshotError::Trailing);
        }
        self.traversal.meter.poll(self.traversal.host)?;
        Ok(())
    }

    fn next_atom(&mut self) -> Result<Option<Atom>, FieldError> {
        if self.codec.is_some() {
            return Err(SnapshotError::Codec(()));
        }
        match self.reader.read() {
            Ok(atom) => Ok(atom),
            Err(error) => {
                self.codec = Some(error);
                Err(SnapshotError::Codec(()))
            }
        }
    }

    fn read(&mut self) -> Result<Atom, FieldError> {
        self.work(1)?;
        if *self.remaining == 0 {
            return Err(SnapshotError::Incomplete);
        }
        let atom = self.next_atom()?.ok_or(SnapshotError::Incomplete)?;
        *self.remaining = self
            .remaining
            .checked_sub(atom.width())
            .ok_or(SnapshotError::Incomplete)?;
        Ok(atom)
    }

    pub fn u8(&mut self) -> Result<u8, FieldError> {
        let Atom::U8(n) = self.read()? else {
            return Err(SnapshotRecordError::FieldType.into());
        };
        Ok(n)
    }

    pub fn u16(&mut self) -> Result<u16, FieldError> {
        let Atom::U16(n) = self.read()? else {
            return Err(SnapshotRecordError::FieldType.into());
        };
        Ok(n)
    }

    pub fn u32(&mut self) -> Result<u32, FieldError> {
        let Atom::U32(n) = self.read()? else {
            return Err(SnapshotRecordError::FieldType.into());
        };
        Ok(n)
    }

    pub fn u64(&mut self) -> Result<u64, FieldError> {
        let Atom::U64(n) = self.read()? else {
            return Err(SnapshotRecordError::FieldType.into());
        };
        Ok(n)
    }

    pub fn flag(&mut self) -> Result<bool, FieldError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(SnapshotRecordError::Flag.into()),
        }
    }

    fn size(&mut self) -> Result<usize, FieldError> {
        usize::try_from(self.u64()?).map_err(|_| SnapshotRecordError::Size.into())
    }

    fn value(&mut self) -> Result<Value, FieldError> {
        match self.u8()? {
            0 => Ok(Value::Undefined),
            1 => Ok(Value::Null),
            2 => Ok(Value::Boolean(false)),
            3 => Ok(Value::Boolean(true)),
            4 => Ok(Value::Number(f64::from_bits(self.u64()?))),
            5 => Ok(Value::String(StringId::new(self.u32()?))),
            6 => Ok(Value::Object(ObjectId::new(self.u32()?))),
            7 => Ok(Value::Symbol(SymbolId::new(self.u32()?))),
            8 => Ok(Value::BigInt(BigIntId::new(self.u32()?))),
            _ => Err(SnapshotRecordError::ValueTag.into()),
        }
    }
}

/// Codec failures carry their original payload in the enclosing decoder call.
pub type FieldError = SnapshotError<Infallible, ()>;

impl FieldError {
    const fn widen<H, C>(self) -> SnapshotError<H, C> {
        match self {
            Self::CodeMigration(error) => SnapshotError::CodeMigration(error),
            Self::Busy => SnapshotError::Busy,
            Self::Version => SnapshotError::Version,
            Self::Incomplete => SnapshotError::Incomplete,
            Self::Trailing => SnapshotError::Trailing,
            Self::Invalid => SnapshotError::Invalid,
            Self::Unbound => SnapshotError::Unbound,
            Self::Record(error) => SnapshotError::Record(error),
            Self::Migration(error) => SnapshotError::Migration(error),
            Self::Fault(fault) => SnapshotError::Fault(fault.widen()),
            // Only a callback fabricating a codec failure has no stored cause.
            Self::Codec(()) => SnapshotError::Fault(Fault::InvalidState),
        }
    }
}

/// Proof that the decoder checked its exact length and codec EOF. It
/// does not authenticate the image or prove application-specific links.
pub struct Completion<'a, H> {
    origin: SnapshotOrigin,
    traversal: Traversal<'a, H>,
}

impl<'a, H> Completion<'a, H> {
    pub const fn origin(&self) -> SnapshotOrigin {
        self.origin
    }

    pub const fn into_traversal(self) -> Traversal<'a, H> {
        self.traversal
    }
}

/// Synchronous scans can spend work and poll cancellation without
/// carrying codec or host error payloads in their stack frames.
pub struct Traversal<'a, H> {
    host: &'a H,
    meter: &'a mut Budget,
}

impl<H: Host> Traversal<'_, H> {
    pub fn spend(&mut self, units: usize) -> Result<(), Stop> {
        self.meter.spend(self.host, Resource::SnapshotWork, units)
    }
}

/// The decoder cannot advance while separately metered verification is
/// pending. Abandoning an unsettled charge invalidates this stream.
pub struct DeferredWork<'a, H> {
    meter: &'a mut Budget,
    host: &'a H,
    complete: bool,
}

impl<H: Host> DeferredWork<'_, H> {
    pub fn remaining(&self) -> Result<Limit, Fault<H::Error>> {
        let resource = Resource::SnapshotWork;
        match self.meter.policy().limit(resource) {
            Limit::Unlimited => Ok(Limit::Unlimited),
            Limit::Finite(limit) => Ok(Limit::Finite(
                limit
                    .checked_sub(self.meter.used(resource))
                    .ok_or(Fault::InvalidState)?,
            )),
        }
    }

    pub fn complete(mut self, units: usize) -> Result<(), Fault<H::Error>> {
        self.meter
            .charge(self.host, Resource::SnapshotWork, units)?;
        self.complete = true;
        Ok(())
    }
}

impl<H> Drop for DeferredWork<'_, H> {
    fn drop(&mut self) {
        if !self.complete {
            self.meter.invalidate();
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum SnapshotError<E, C> {
    CodeMigration(CodeMigrationError),
    Busy,
    Version,
    Incomplete,
    Trailing,
    Invalid,
    Unbound,
    Record(SnapshotRecordError),
    Migration(MigrationError),
    Fault(Fault<E>),
    Codec(C),
}

impl<E, C> SnapshotError<E, C> {
    /// Report the failed historical step without exposing guest data.
    /// Current records keep their ordinary invalid-input verdict.
    pub fn malformed(step: Option<RecordStep>) -> Self {
        match step {
            Some(step) => step.error(MigrationIssue::Malformed).into(),
            None => Self::Invalid,
        }
    }

    /// Require a reference to have the expected role in a provisional store.
    /// Keep a refusal or shortened storage view distinct from an invalid link.
    pub fn require_link(valid: Result<bool, Fault<E>>) -> Result<(), Self> {
        if valid.map_err(Self::link)? {
            Ok(())
        } else {
            Err(SnapshotRecordError::Reference.into())
        }
    }

    /// Invalid links in an image are input errors. Storage and policy
    /// failures while checking those links retain their original types.
    pub fn link(fault: Fault<E>) -> Self {
        match fault {
            Fault::InvalidState => SnapshotRecordError::Reference.into(),
            Fault::Host(_)
            | Fault::Bytecode(_)
            | Fault::SharedBinding(_)
            | Fault::MissingCapability(_)
            | Fault::Cancelled
            | Fault::Exhausted(_)
            | Fault::Capacity
            | Fault::Overflow
            | Fault::Unsupported => Self::Fault(fault),
        }
    }
}

impl<E, C> From<CodeMigrationError> for SnapshotError<E, C> {
    fn from(error: CodeMigrationError) -> Self {
        Self::CodeMigration(error)
    }
}

impl<E, C> From<Stop> for SnapshotError<E, C> {
    fn from(stop: Stop) -> Self {
        Self::Fault(stop.fault())
    }
}

impl<E, C> From<Fault<E>> for SnapshotError<E, C> {
    fn from(fault: Fault<E>) -> Self {
        Self::Fault(fault)
    }
}

impl<E, C> From<SnapshotRecordError> for SnapshotError<E, C> {
    fn from(error: SnapshotRecordError) -> Self {
        Self::Record(error)
    }
}

impl<E, C> From<MigrationError> for SnapshotError<E, C> {
    fn from(error: MigrationError) -> Self {
        Self::Migration(error)
    }
}

impl<E, C> fmt::Display for SnapshotError<E, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CodeMigration(error) => error.fmt(f),
            Self::Busy => f.write_str("instance is busy"),
            Self::Version => f.write_str("incompatible snapshot version"),
            Self::Incomplete => f.write_str("incomplete snapshot"),
            Self::Trailing => f.write_str("trailing snapshot data"),
            Self::Invalid => f.write_str("invalid snapshot data"),
            Self::Unbound => f.write_str("unbound snapshot capability"),
            Self::Record(record) => record.fmt(f),
            Self::Migration(error) => error.fmt(f),
            Self::Fault(fault) => fault.fmt(f),
            Self::Codec(_) => f.write_str("snapshot codec failure"),
        }
    }
}

impl<E: Error + 'static, C: Error + 'static> Error for SnapshotError<E, C> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::CodeMigration(error) => Some(error),
            Self::Codec(e) => Some(e),
            Self::Fault(e) => Some(e),
            Self::Record(e) => Some(e),
            Self::Migration(e) => Some(e),
            Self::Busy
            | Self::Version
            | Self::Incomplete
            | Self::Trailing
            | Self::Invalid
            | Self::Unbound => None,
        }
    }
}

/// A well-framed codec field can still violate the schema or the
/// trusted checkpoint. These errors contain no guest data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotRecordError {
    FieldType,
    Flag,
    ValueTag,
    Size,
    Usage(Resource),
    RealmFlag,
    Reference,
}

impl fmt::Display for SnapshotRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FieldType => f.write_str("unexpected snapshot field type"),
            Self::Flag => f.write_str("invalid snapshot flag"),
            Self::ValueTag => f.write_str("invalid snapshot value tag"),
            Self::Size => f.write_str("unrepresentable snapshot size"),
            Self::Usage(resource) => write!(
                f,
                "snapshot usage disagrees with checkpoint for {resource:?}"
            ),
            Self::RealmFlag => f.write_str("snapshot realm flag disagrees with global tables"),
            Self::Reference => f.write_str("invalid snapshot reference"),
        }
    }
}

impl Error for SnapshotRecordError {}

fn inherit<H>(host: &H, old: &Budget, ceiling: &Policy) -> Result<Budget, Stop>
where
    H: Host,
{
    let mut policy = Policy::permissive();
    for &resource in Resource::ALL {
        policy.set(
            resource,
            old.policy().limit(resource).min(ceiling.limit(resource)),
        );
    }
    let mut budget = Budget::new(&policy);
    for &resource in Resource::ALL {
        if !resource.is_live() {
            budget.spend(host, resource, old.used(resource))?;
        }
    }
    Ok(budget)
}
