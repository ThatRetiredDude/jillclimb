//! Typed, format-independent snapshot streams. The checkpoint is trusted
//! embedder state. It must never be reconstructed from untrusted guest data.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;

use jillclimb_migration::Chain;
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource, Stop};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

pub use jillclimb_policy::Host;

macro_rules! named_fields {
    ($method:ident, $error:ty) => {
        $method!(named_u8, u8, u8, U8, $error);
        $method!(named_u16, u16, u16, U16, $error);
        $method!(named_u32, u32, u32, U32, $error);
        $method!(named_u64, u64, u64, U64, $error);
        $method!(named_flag, flag, bool, Flag, $error);
        $method!(named_size, size, usize, U64, $error);
    };
}

macro_rules! write_field {
    ($named:ident, $method:ident, $ty:ty, $kind:ident, $error:ty) => {
        pub fn $named(&mut self, name: &'static str, value: $ty) -> Result<(), $error> {
            self.structure(Structure::Field(name, FieldKind::$kind))?;
            self.$method(value)
        }
    };
}

macro_rules! read_field {
    ($named:ident, $method:ident, $ty:ty, $kind:ident, $error:ty) => {
        pub fn $named(&mut self, name: &'static str) -> Result<$ty, $error> {
            self.structure(Structure::Field(name, FieldKind::$kind))?;
            self.$method()
        }
    };
}

macro_rules! snapshot_field {
    ($named:ident, $method:ident, $ty:ty, $kind:ident, $error:ty) => {
        impl Snapshot for $ty {
            const SCHEMA: Schema = Schema::Scalar(FieldKind::$kind);

            fn write_snapshot<H, W>(
                &self,
                out: &mut Encoder<'_, H, W>,
                name: &'static str,
            ) -> Result<(), SnapshotError<H::Error, W::Error>>
            where
                H: Host,
                W: Writer,
            {
                out.$named(name, *self)
            }

            fn read_snapshot<H, R>(
                input: &mut Decoder<'_, H, R>,
                name: &'static str,
            ) -> Result<Self, SnapshotError<H::Error, R::Error>>
            where
                H: Host,
                R: Reader,
            {
                input.$named(name)
            }
        }
    };
}

/// New snapshots always use the current realm format.
pub const SNAPSHOT_VERSION: u32 = 37;
/// First realm format with a migration path to the current writer.
pub const OLDEST_SNAPSHOT_VERSION: u32 = 26;

const UPGRADES: Chain<Step> = jillclimb_migration::chain!(
    OLDEST_SNAPSHOT_VERSION,
    SNAPSHOT_VERSION,
    [
        Step::RetainImportGraph,
        Step::IndexParkedFrames,
        Step::SingleLocaleMode,
        Step::RegistrationRealm,
        Step::Reserved,
        Step::MirrorOwners,
        Step::JobSources,
        Step::ProtectedLocal,
        Step::SafeMigration,
        Step::OwnedRoots,
        Step::HostBindings,
    ]
);

/// A named part of the snapshot stream. The enclosing record chooses the
/// name, so one type can appear in several roles without changing the wire.
pub trait Snapshot: Sized {
    const SCHEMA: Schema;

    fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        name: &'static str,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer;

    fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
        name: &'static str,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader;
}

/// Opt in with `#[snapshot(validate)]`. Only check local invariants here:
/// references into other stores may still be unresolved during decoding.
pub trait ValidateSnapshot {
    fn validate_snapshot(&self) -> bool;
}

/// Ordered fields and explicit one-byte tags, independent of Rust layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Schema {
    Scalar(FieldKind),
    Record(&'static [(&'static str, Self)]),
    Enum(&'static [(&'static str, u8)]),
}

named_fields!(snapshot_field, ());

/// Structural events describe the same stream on save and restore. A field
/// precedes its atom; repeated fields and records retain their original order.
/// Only successful operations guarantee balanced records. These events consume
/// no logical bytes and do not grant authority to the codec.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Structure {
    Begin(&'static str),
    Field(&'static str, FieldKind),
    End,
}

/// The storage type of a named atom. Flags use a single zero or one byte.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldKind {
    U8,
    U16,
    U32,
    U64,
    Flag,
}

/// A codec must bound its own encoded size and work. Discard partial output
/// unless export returns a checkpoint.
pub trait Writer {
    type Error: Error + 'static;

    /// Positional codecs can ignore field names and record boundaries.
    fn structure(&mut self, _event: Structure) -> Result<(), Self::Error> {
        Ok(())
    }

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error>;
}

/// Return `None` only at the end of the stream. A partial encoded field
/// must produce a codec error. The codec must check framing and bound
/// encoded size and decoding work, including decompression.
pub trait Reader: Send {
    type Error: Error + 'static;

    /// Positional codecs can ignore field names and record boundaries.
    fn structure(&mut self, _event: Structure) -> Result<(), Self::Error> {
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Atom>, Self::Error>;
}

/// Host-controlled authorization for restoring a specific snapshot.
/// Keep it in trusted storage and authenticate it together with the
/// stream. To prevent forks or rollback, restrict which checkpoints
/// can still be used.
#[derive(Debug)]
pub struct Checkpoint {
    budget: Budget,
    bytes: usize,
}

impl Checkpoint {
    /// Recover metadata from trusted storage. This authorizes the policy and
    /// spent counters in `budget`. Recorded frames must all belong to idle
    /// suspensions. Never pass counters from the guest stream.
    pub fn from_trusted_parts<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<Self, Fault<Infallible>>
    where
        H: Cancellation,
    {
        budget.status()?;
        let mut saved = Budget::new(budget.policy());
        for &resource in Resource::ALL {
            saved
                .spend(host, resource, budget.used(resource))
                .map_err(Stop::fault)?;
        }
        Ok(Self {
            budget: saved,
            bytes,
        })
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
    status: Result<(), Stop>,
    bytes: usize,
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
    /// frame in the suspension table.
    pub fn with_suspensions(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        version: u32,
        parked: usize,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::start(host, writer, live, version, parked, "standalone")
    }

    fn start(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        version: u32,
        parked: usize,
        name: &'static str,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        live.status()?;
        if live.used(Resource::Frames) != parked {
            return Err(SnapshotError::Busy);
        }
        let mut stream = Self {
            host,
            writer,
            status: Ok(()),
            bytes: 0,
            live,
        };
        stream.begin(name)?;
        stream.named_u32("version", version)?;
        Ok(stream)
    }

    /// Frame a complete realm using the current snapshot version.
    pub fn realm(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        parked: usize,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::start(host, writer, live, SNAPSHOT_VERSION, parked, "realm")
    }

    pub const fn spent_fuel(&self) -> usize {
        self.live.used(Resource::Fuel)
    }

    pub fn finish(mut self) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>> {
        self.check()?;
        self.end()?;
        Ok(
            Checkpoint::from_trusted_parts(self.host, self.live, self.bytes)
                .map_err(Fault::widen)?,
        )
    }

    pub fn check(&mut self) -> Result<(), SnapshotError<H::Error, W::Error>> {
        poll(self.host, &mut self.status)?;
        Ok(())
    }

    fn write(&mut self, atom: Atom) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.check()?;
        let Some(bytes) = self.bytes.checked_add(atom.width()) else {
            self.status = Err(Stop::Overflow);
            return Err(Stop::Overflow.into());
        };
        self.bytes = bytes;
        self.writer.write(atom).map_err(SnapshotError::Codec)
    }

    fn structure(&mut self, event: Structure) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.writer.structure(event).map_err(SnapshotError::Codec)
    }

    pub fn begin(&mut self, name: &'static str) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.structure(Structure::Begin(name))
    }

    pub fn end(&mut self) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.structure(Structure::End)
    }

    named_fields!(write_field, SnapshotError<H::Error, W::Error>);

    pub fn named_value(
        &mut self,
        name: &'static str,
        value: Value,
    ) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.begin(name)?;
        self.value(value)?;
        self.end()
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
        let (tag, name, index) = match value {
            Value::Undefined => return self.named_u8("tag", 0),
            Value::Null => return self.named_u8("tag", 1),
            Value::Boolean(false) => return self.named_u8("tag", 2),
            Value::Boolean(true) => return self.named_u8("tag", 3),
            Value::Number(number) => {
                self.named_u8("tag", 4)?;
                return self.named_u64("number_bits", number.to_bits());
            }
            Value::String(id) => (5, "string_id", id.index()),
            Value::Object(id) => (6, "object_id", id.index()),
            Value::Symbol(id) => (7, "symbol_id", id.index()),
            Value::BigInt(id) => (8, "bigint_id", id.index()),
        };
        self.named_u8("tag", tag)?;
        self.named_u32(name, index)
    }
}

pub struct Decoder<'a, H, R> {
    host: &'a H,
    reader: &'a mut R,
    status: Result<(), Stop>,
    remaining: usize,
    checkpoint: &'a Checkpoint,
    expected_memory: usize,
    upgrades: &'static [Step],
}

impl<'a, H: Host, R: Reader> Decoder<'a, H, R> {
    /// Standalone records have their own versions, not realm migrations.
    pub fn new(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
        version: u32,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        let (mut stream, budget) = Self::open(host, reader, checkpoint, ceiling)?;
        stream.begin("standalone")?;
        if stream.named_u32("version")? != version {
            return Err(SnapshotError::Version);
        }
        Ok((stream, budget))
    }

    /// Select the complete migration path before consuming any sections.
    /// Record readers apply it while staging the new, still isolated realm.
    pub fn realm(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        let (mut stream, budget) = Self::open(host, reader, checkpoint, ceiling)?;
        stream.begin("realm")?;
        let version = stream.named_u32("version")?;
        // Mirror ownership landed as v32. There was no v31 writer on main.
        if version == 31 {
            return Err(SnapshotError::Version);
        }
        stream.upgrades = UPGRADES.from(version).ok_or(SnapshotError::Version)?;
        Ok((stream, budget))
    }

    /// The trusted checkpoint defines the logical extent and resource limits
    /// even when the host chooses a different encoding for the next snapshot.
    fn open(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        let budget = inherit(host, &checkpoint.budget, ceiling)?;
        let stream = Self {
            host,
            reader,
            status: Ok(()),
            remaining: checkpoint.bytes,
            checkpoint,
            expected_memory: checkpoint.budget.used(Resource::MemoryBytes),
            upgrades: &[],
        };
        Ok((stream, budget))
    }

    pub fn legacy_realms(&self) -> bool {
        self.upgrades.contains(&Step::RegistrationRealm)
    }

    pub fn legacy_mirrors(&self) -> bool {
        self.upgrades.contains(&Step::MirrorOwners)
    }

    pub fn legacy_jobs(&self) -> bool {
        self.upgrades.contains(&Step::JobSources)
    }

    pub fn legacy_disposal(&self) -> bool {
        self.upgrades.contains(&Step::SafeMigration)
    }

    pub fn requires_mirror_owner(&self) -> bool {
        self.upgrades.contains(&Step::ProtectedLocal)
    }

    pub fn legacy_gc(&self) -> bool {
        self.upgrades.contains(&Step::OwnedRoots)
    }

    pub fn supports_host_bindings(&self) -> bool {
        !self.upgrades.contains(&Step::HostBindings)
    }

    pub fn supports_compact_roots(&self) -> bool {
        !self.upgrades.contains(&Step::ProtectedLocal)
    }

    pub fn legacy_adapter_origin(&self) -> bool {
        self.upgrades.contains(&Step::SafeMigration)
    }

    /// Before v29 an empty realm serialized no locale flag. A disabled
    /// realm and an enabled one have identical checkpoints and bytes.
    pub fn heap_present(&mut self) -> Result<bool, SnapshotError<H::Error, R::Error>> {
        let present = self.named_flag("has_heap")?;
        if !present && self.upgrades.contains(&Step::SingleLocaleMode) {
            return Err(SnapshotRecordError::MissingLocaleMode.into());
        }
        Ok(present)
    }

    /// Every heap through v28 included its locale mode, independent of
    /// mutations to globalThis.Intl. Never silently change locale methods.
    pub fn migrate_locale_mode(&mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if self.upgrades.contains(&Step::SingleLocaleMode) && !self.named_flag("intl")? {
            return Err(SnapshotRecordError::UnsupportedLocaleMode.into());
        }
        Ok(())
    }

    /// A private synchronous import in v26 could omit the original resolver's
    /// edges. Even a side-effect-only import needs a grant; its target cannot
    /// be recovered from the bindings. Later writers must include every edge.
    pub fn missing_import_graph(&self) -> SnapshotError<H::Error, R::Error> {
        if self.upgrades.contains(&Step::RetainImportGraph) {
            SnapshotError::Record(SnapshotRecordError::MissingImportGraph)
        } else {
            SnapshotError::Invalid
        }
    }

    pub fn finish(mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.end()?;
        self.fields(Fields::check_end)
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

    /// Usage from the trusted checkpoint after migration. A restored section must
    /// charge the destination budget for its actual live records.
    pub const fn expected(&self, resource: Resource) -> usize {
        if matches!(resource, Resource::MemoryBytes) {
            self.expected_memory
        } else {
            self.checkpoint.budget.used(resource)
        }
    }

    /// v28 adds an owner index to every retained slot, including spare capacity.
    /// Replace only the table's contribution to the checkpoint. The allocation
    /// still has to fit both the saved policy and the receiver's ceiling.
    pub fn require_frame_table<Previous, Current>(
        &mut self,
        budget: &Budget,
        capacity: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if self.upgrades.contains(&Step::IndexParkedFrames) {
            self.reprice_store::<Previous, Current>(budget, capacity)
        } else {
            self.require_store::<Current>(budget, capacity)
        }
    }

    /// A table may grow only after its original extent fits the unspent
    /// checkpoint. Other tables may already have been repriced.
    pub fn reprice_store<Previous, Current>(
        &mut self,
        budget: &Budget,
        capacity: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        let previous = capacity
            .checked_mul(size_of::<Previous>())
            .ok_or(SnapshotRecordError::Size)?;
        self.require_memory(budget, previous)?;
        let current = capacity
            .checked_mul(size_of::<Current>())
            .ok_or(SnapshotRecordError::Size)?;
        self.expected_memory = self
            .expected_memory
            .checked_sub(previous)
            .and_then(|rest| rest.checked_add(current))
            .ok_or(SnapshotRecordError::Size)?;
        Ok(())
    }

    /// Bound untrusted retained capacities by the original allocation, even
    /// when the host disables optional quotas. The realm must still reserve
    /// actual storage under the new policy.
    pub fn require_memory(
        &self,
        budget: &Budget,
        additional: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        let total = budget
            .used(Resource::MemoryBytes)
            .checked_add(additional)
            .ok_or(SnapshotRecordError::Size)?;
        if total > self.expected(Resource::MemoryBytes) {
            return Err(SnapshotRecordError::Usage(Resource::MemoryBytes).into());
        }
        Ok(())
    }

    /// Preflight a typed store before requesting its backing buffer.
    pub fn require_store<T>(
        &self,
        budget: &Budget,
        count: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        let bytes = count
            .checked_mul(size_of::<T>())
            .ok_or(SnapshotRecordError::Size)?;
        self.require_memory(budget, bytes)
    }

    /// Compare every live and cumulative resource before exposing a realm.
    pub fn reconcile(&self, budget: &Budget) -> Result<(), SnapshotError<H::Error, R::Error>> {
        for &resource in Resource::ALL {
            if budget.used(resource) != self.expected(resource) {
                return Err(SnapshotRecordError::Usage(resource).into());
            }
        }
        Ok(())
    }

    pub fn check(&mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        poll(self.host, &mut self.status)?;
        Ok(())
    }

    /// Let synchronous validation check cancellation without codec payloads.
    pub const fn traversal(&mut self) -> Traversal<'_, H> {
        Traversal {
            host: self.host,
            status: &mut self.status,
        }
    }

    /// Poll the storage reservation after releasing scratch, then pass its
    /// result here. A terminal decoder error
    /// during traversal precedes a cancellation observed during cleanup.
    pub fn after_cleanup(&self, cleanup: Result<(), Stop>) -> Result<(), Fault<H::Error>> {
        self.status.map_err(Stop::fault)?;
        cleanup.map_err(Stop::fault)
    }

    /// Decode one record without carrying host or codec payloads through
    /// its nested field readers. The first codec failure stays here until
    /// the record returns, even if a callback ignores the failure.
    pub fn fields<'s, T>(
        &'s mut self,
        read: impl FnOnce(&mut Fields<'s, H, R>) -> Result<T, FieldError>,
    ) -> Result<T, SnapshotError<H::Error, R::Error>> {
        let mut fields = Fields {
            reader: self.reader,
            remaining: &mut self.remaining,
            traversal: Traversal {
                host: self.host,
                status: &mut self.status,
            },
            codec: None,
        };
        let result = read(&mut fields);
        if let Some(error) = fields.codec {
            return Err(SnapshotError::Codec(error));
        }
        result.map_err(FieldError::widen)
    }

    fn structure(&mut self, event: Structure) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.fields(|fields| fields.structure(event))
    }

    pub fn begin(&mut self, name: &'static str) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.structure(Structure::Begin(name))
    }

    pub fn end(&mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.structure(Structure::End)
    }

    named_fields!(read_field, SnapshotError<H::Error, R::Error>);

    pub fn named_value(
        &mut self,
        name: &'static str,
    ) -> Result<Value, SnapshotError<H::Error, R::Error>> {
        self.begin(name)?;
        let value = self.value()?;
        self.end()?;
        Ok(value)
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

#[derive(PartialEq)]
enum Step {
    // v26 and v27 share the wire layout. A cached import must pass the
    // current graph checks before its namespace can be reused.
    RetainImportGraph,
    // v28 stores two links per slot in memory, not in the stream.
    IndexParkedFrames,
    // v29 drops the trailing Intl flag from each heap.
    SingleLocaleMode,
    RegistrationRealm,
    // main never emitted v31.
    Reserved,
    MirrorOwners,
    JobSources,
    // v34 preserves detach protection even when the original writer
    // predates memory ownership. A restore must never manufacture an owner.
    ProtectedLocal,
    // v35 adds a paired disposal owner and reaction. Earlier jobs use
    // ordinary callable handlers and must keep their original records.
    // Older migrations could relabel legacy Wasm adapter code as guest
    // source, even in streams that support explicit adapter origins.
    SafeMigration,
    // Older writers had stable heap slots and no table of owned host roots.
    OwnedRoots,
    // Earlier writers have no stable function keys or native host methods.
    HostBindings,
}

/// A single synchronous read borrows the framed stream and its cancellation state.
/// Nested parsers borrow this view even when the codec error is large.
pub struct Fields<'a, H, R: Reader> {
    reader: &'a mut R,
    remaining: &'a mut usize,
    traversal: Traversal<'a, H>,
    codec: Option<R::Error>,
}

impl<H: Host, R: Reader> Fields<'_, H, R> {
    fn check_end(&mut self) -> Result<(), FieldError> {
        self.traversal.check()?;
        if *self.remaining != 0 {
            return Err(SnapshotError::Incomplete);
        }
        if self.codec(Reader::read)?.is_some() {
            return Err(SnapshotError::Trailing);
        }
        self.traversal.check()?;
        Ok(())
    }

    fn codec<T>(
        &mut self,
        call: impl FnOnce(&mut R) -> Result<T, R::Error>,
    ) -> Result<T, FieldError> {
        if self.codec.is_some() {
            return Err(SnapshotError::Codec(()));
        }
        match call(self.reader) {
            Ok(value) => Ok(value),
            Err(error) => {
                self.codec = Some(error);
                Err(SnapshotError::Codec(()))
            }
        }
    }

    fn read(&mut self) -> Result<Atom, FieldError> {
        self.traversal.check()?;
        if *self.remaining == 0 {
            return Err(SnapshotError::Incomplete);
        }
        let atom = self.codec(Reader::read)?.ok_or(SnapshotError::Incomplete)?;
        *self.remaining = self
            .remaining
            .checked_sub(atom.width())
            .ok_or(SnapshotError::Incomplete)?;
        Ok(atom)
    }

    fn structure(&mut self, event: Structure) -> Result<(), FieldError> {
        self.codec(|reader| reader.structure(event))
    }

    named_fields!(read_field, FieldError);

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
        match self.named_u8("tag")? {
            0 => Ok(Value::Undefined),
            1 => Ok(Value::Null),
            2 => Ok(Value::Boolean(false)),
            3 => Ok(Value::Boolean(true)),
            4 => Ok(Value::Number(f64::from_bits(
                self.named_u64("number_bits")?,
            ))),
            5 => Ok(Value::String(StringId::new(self.named_u32("string_id")?))),
            6 => Ok(Value::Object(ObjectId::new(self.named_u32("object_id")?))),
            7 => Ok(Value::Symbol(SymbolId::new(self.named_u32("symbol_id")?))),
            8 => Ok(Value::BigInt(BigIntId::new(self.named_u32("bigint_id")?))),
            _ => Err(SnapshotRecordError::ValueTag.into()),
        }
    }
}

/// Codec failures carry their original payload in the enclosing decoder call.
pub type FieldError = SnapshotError<Infallible, ()>;

impl FieldError {
    const fn widen<H, C>(self) -> SnapshotError<H, C> {
        match self {
            Self::Busy => SnapshotError::Busy,
            Self::Version => SnapshotError::Version,
            Self::Incomplete => SnapshotError::Incomplete,
            Self::Trailing => SnapshotError::Trailing,
            Self::Invalid => SnapshotError::Invalid,
            Self::Unbound => SnapshotError::Unbound,
            Self::Record(error) => SnapshotError::Record(error),
            Self::Fault(fault) => SnapshotError::Fault(fault.widen()),
            // Only a callback fabricating a codec failure has no stored cause.
            Self::Codec(()) => SnapshotError::Fault(Fault::InvalidState),
        }
    }
}

/// Synchronous scans can poll cancellation without host or codec error payloads.
pub struct Traversal<'a, H> {
    host: &'a H,
    status: &'a mut Result<(), Stop>,
}

impl<H: Host> Traversal<'_, H> {
    pub fn check(&mut self) -> Result<(), Stop> {
        poll(self.host, self.status)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum SnapshotError<E, C> {
    Busy,
    Version,
    Incomplete,
    Trailing,
    Invalid,
    Unbound,
    Record(SnapshotRecordError),
    Fault(Fault<E>),
    Codec(C),
}

impl<E, C> SnapshotError<E, C> {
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

impl<E, C> fmt::Display for SnapshotError<E, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("instance is busy"),
            Self::Version => f.write_str("incompatible snapshot version"),
            Self::Incomplete => f.write_str("incomplete snapshot"),
            Self::Trailing => f.write_str("trailing snapshot data"),
            Self::Invalid => f.write_str("invalid snapshot data"),
            Self::Unbound => f.write_str("unbound snapshot capability"),
            Self::Record(record) => record.fmt(f),
            Self::Fault(fault) => fault.fmt(f),
            Self::Codec(_) => f.write_str("snapshot codec failure"),
        }
    }
}

impl<E: Error + 'static, C: Error + 'static> Error for SnapshotError<E, C> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Codec(e) => Some(e),
            Self::Fault(e) => Some(e),
            Self::Record(e) => Some(e),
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
    MissingImportGraph,
    MissingRegistrationRealm,
    UnsupportedLocaleMode,
    MissingLocaleMode,
    MissingAdapterOrigin,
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
            Self::MissingImportGraph => f.write_str("legacy snapshot lacks import dependencies"),
            Self::MissingRegistrationRealm => {
                f.write_str("legacy snapshot lacks the registration realm")
            }
            Self::MissingLocaleMode => f.write_str("legacy realm lacks its Intl mode"),
            Self::MissingAdapterOrigin => f.write_str("legacy realm lacks the Wasm adapter origin"),
            Self::UnsupportedLocaleMode => f.write_str("legacy realm disabled Intl"),
            Self::Reference => f.write_str("invalid snapshot reference"),
        }
    }
}

impl Error for SnapshotRecordError {}

/// Keep the first failure local to the stream, so a failed snapshot leaves
/// the running realm's budget intact.
fn poll<H>(host: &H, status: &mut Result<(), Stop>) -> Result<(), Stop>
where
    H: Host,
{
    if status.is_ok() && host.cancelled() {
        *status = Err(Stop::Cancelled);
    }
    *status
}

fn inherit<H>(host: &H, old: &Budget, ceiling: &Policy) -> Result<Budget, Stop>
where
    H: Host,
{
    let mut policy = Policy::permissive();
    for &resource in Resource::ALL {
        let mut limit = old.policy().limit(resource).min(ceiling.limit(resource));
        if resource == Resource::Fuel {
            // A stricter host may leave the guest no credit. Keep its spent
            // fuel so the next dispatch can park and request a refill.
            limit = limit.max(Limit::Finite(old.used(resource)));
        }
        policy.set(resource, limit);
    }
    let mut budget = Budget::new(&policy);
    for &resource in Resource::ALL {
        if !resource.is_live() {
            budget.spend(host, resource, old.used(resource))?;
        }
    }
    Ok(budget)
}
