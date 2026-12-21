//! Typed, format-independent snapshot streams. The checkpoint is trusted
//! embedder state. It must never be reconstructed from untrusted guest data.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::num::NonZeroU64;
use core::ops::Deref;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use jillclimb_migration::Chain;
use jillclimb_policy::{
    Account, Budget, Cancellation, Fault, Limit, OwnedBudget, Policy, Resource, Stop,
};
use jillclimb_value::{BigIntId, BigIntSpace, ObjectId, StringId, SymbolId, Value};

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
pub const SNAPSHOT_VERSION: u32 = 38;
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
        Step::OwnedStorage,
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

    /// Only structured codecs borrow the stream for field names and record
    /// boundaries. Positional codecs have no host callback to poll here.
    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = None;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error>;
}

/// Return `None` only at the end of the stream. A partial encoded field
/// must produce a codec error. The codec must check framing and bound
/// encoded size and decoding work, including decompression.
pub trait Reader: Send {
    type Error: Error + 'static;

    /// Only structured codecs borrow the stream for field names and record
    /// boundaries. Positional codecs have no host callback to poll here.
    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = None;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error>;
}

pub type StructureCallback<C, E> = fn(&mut C, Structure) -> Result<(), E>;

#[derive(Clone, Copy, Debug)]
enum Provenance {
    Embedded,
    Owned35,
    Owned36,
    Owned37,
}

/// Host-controlled authorization for restoring a specific snapshot.
/// Keep it in trusted storage and authenticate it together with the
/// stream. To prevent forks or rollback, restrict which checkpoints
/// can still be used.
#[derive(Debug)]
pub struct Checkpoint {
    budget: OwnedBudget,
    bytes: usize,
    capture: Capture,
    provenance: Provenance,
}

impl Checkpoint {
    /// Recover metadata from trusted storage. This authorizes the policy and
    /// spent counters in `budget`. Recorded frames must all belong to idle
    /// suspensions. Never pass counters from the guest stream.
    /// For v35 realms without programs this selects the main writer.
    /// For v36 it selects the main writer with durable host roots.
    /// For v37 it selects the main writer with native host bindings.
    /// See [`StoredCheckpoint::from_owned_v35`], [`StoredCheckpoint::from_owned_v36`]
    /// and [`StoredCheckpoint::from_owned_v37`] for the storage previews.
    pub fn from_trusted_parts<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<StoredCheckpoint, Fault<Infallible>>
    where
        H: Cancellation,
    {
        Self::record(host, budget, bytes).map(StoredCheckpoint)
    }

    fn record<H>(host: &H, budget: &Budget, bytes: usize) -> Result<Self, Fault<Infallible>>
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
        // A new checkpoint owns a new meter, even for the same bytes and
        // counters. Do not encode this process-local identity in the stream.
        let capture = Capture(saved.account().ok_or(Fault::Overflow)?);
        Ok(Self {
            budget: saved,
            bytes,
            capture,
            provenance: Provenance::Embedded,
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

/// Realm-local identity. Authenticate this with the exact checkpoint before
/// using it to rebind a host function. Freed identities are never reassigned.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct HandleId(u64);

impl HandleId {
    pub const fn new(id: u64) -> Self {
        Self(id)
    }
    pub const fn index(self) -> u64 {
        self.0
    }
}

/// One live handle namespace. A payer can fund multiple tables.
pub struct RootIssuer {
    attached: AtomicBool,
    account: Account,
    table: NonZeroU64,
}

impl RootIssuer {
    pub fn issue(budget: &mut Budget) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(u64::MAX >> u8::BITS);
        let n = NEXT
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()?;
        Some(Self {
            account: budget.account()?,
            table: NonZeroU64::new(n)?,
            attached: AtomicBool::new(false),
        })
    }

    pub const fn binding(&self) -> RootBinding<'_> {
        RootBinding(self)
    }

    pub const fn stamp(&self) -> RootStamp {
        let [bytes @ .., _] = self.table.get().to_le_bytes();
        RootStamp(bytes)
    }

    pub const fn account(&self) -> Account {
        self.account
    }
}

/// Seven bytes of table identity fit beside the tag of a host-stored value.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct RootStamp([u8; size_of::<u64>() - 1]);

/// A heap can verify the issuing table without gaining the issuer
/// that creates handle keys. Restoring a table issues a fresh binding.
pub struct RootBinding<'a>(&'a RootIssuer);

/// Only one heap may hold this association. A heap duplicate starts unbound.
pub struct HeapRoots(RootStamp);

impl RootBinding<'_> {
    /// Reject an existing foreign association before spending on an entry.
    /// An unbound issuer can still be claimed before the final atomic attach.
    pub fn can_attach<E>(
        &self,
        budget: &Budget,
        target: Option<&HeapRoots>,
    ) -> Result<(), Fault<E>> {
        self.0.account.check(budget)?;
        match target {
            Some(owner) if owner.0 == self.0.stamp() => Ok(()),
            None if !self.0.attached.load(Relaxed) => Ok(()),
            Some(_) | None => Err(Fault::InvalidState),
        }
    }

    pub fn attach<E>(
        self,
        budget: &Budget,
        target: &mut Option<HeapRoots>,
    ) -> Result<(), Fault<E>> {
        self.0.account.check(budget)?;
        let stamp = self.0.stamp();
        if let Some(owner) = target {
            if owner.0 != stamp {
                return Err(Fault::InvalidState);
            }
        } else {
            if self.0.attached.swap(true, Relaxed) {
                return Err(Fault::InvalidState);
            }
            *target = Some(HeapRoots(stamp));
        }
        Ok(())
    }
}

/// A persistent root identified in the table that issued it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RootKey {
    table: NonZeroU64,
    id: HandleId,
}

impl RootKey {
    pub const fn new(owner: &RootIssuer, id: HandleId) -> Self {
        Self {
            table: owner.table,
            id,
        }
    }

    pub const fn id(self) -> HandleId {
        self.id
    }

    pub fn local(self, owner: &RootIssuer) -> Option<HandleId> {
        (self.table == owner.table).then_some(self.id)
    }
}

/// An in-memory capture accepts only roots from the source realm.
#[derive(Debug)]
pub struct CapturedCheckpoint {
    checkpoint: Checkpoint,
    table: NonZeroU64,
    roots: u64,
}

impl CapturedCheckpoint {
    /// Identities issued after the capture are outside its root table.
    pub fn object(&self, object: RootKey) -> Option<SavedObject> {
        (self.table == object.table && object.id.index() < self.roots).then_some(SavedObject {
            capture: self.checkpoint.capture,
            id: object.id,
        })
    }
}

impl Deref for CapturedCheckpoint {
    type Target = Checkpoint;

    fn deref(&self) -> &Checkpoint {
        &self.checkpoint
    }
}

/// Metadata reconstructed from authenticated storage, without a live issuer.
#[derive(Debug)]
pub struct StoredCheckpoint(Checkpoint);

impl StoredCheckpoint {
    /// Authorize a realm from the v35 writer with owned storage and bytecode
    /// v24. Authenticate the writer, budget and extent together with the
    /// stream. A realm with no retained program can still contain charged
    /// buffers or jobs but has no embedded bytecode version to distinguish
    /// the two v35 layouts. Never infer the writer from live counters.
    pub fn from_owned_v35<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<Self, Fault<Infallible>>
    where
        H: Cancellation,
    {
        let mut checkpoint = Checkpoint::record(host, budget, bytes)?;
        checkpoint.provenance = Provenance::Owned35;
        Ok(Self(checkpoint))
    }

    /// Select the v36 writer with owned storage and no garbage collector.
    /// Both v36 writers exported bytecode v25. Authenticate the writer's
    /// identity with the entire stream before choosing its migration.
    pub fn from_owned_v36<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<Self, Fault<Infallible>>
    where
        H: Cancellation,
    {
        let mut checkpoint = Checkpoint::record(host, budget, bytes)?;
        checkpoint.provenance = Provenance::Owned36;
        Ok(Self(checkpoint))
    }

    /// Select the v37 writer with owned storage and durable roots but no
    /// native host bindings. Both v37 writers exported bytecode v25.
    /// Authenticate the writer identity with the checkpoint and stream.
    pub fn from_owned_v37<H>(
        host: &H,
        budget: &Budget,
        bytes: usize,
    ) -> Result<Self, Fault<Infallible>>
    where
        H: Cancellation,
    {
        let mut checkpoint = Checkpoint::record(host, budget, bytes)?;
        checkpoint.provenance = Provenance::Owned37;
        Ok(Self(checkpoint))
    }

    /// Only select root IDs authenticated with the checkpoint and stream.
    pub const fn trusted_object(&self, id: HandleId) -> SavedObject {
        SavedObject {
            capture: self.0.capture,
            id,
        }
    }

    /// Stable slots are meaningful only before collection in a legacy image.
    pub const fn trusted_legacy_object(&self, id: ObjectId) -> SavedObject<ObjectId> {
        SavedObject {
            capture: self.0.capture,
            id,
        }
    }
}

impl Deref for StoredCheckpoint {
    type Target = Checkpoint;

    fn deref(&self) -> &Checkpoint {
        &self.0
    }
}

/// A host object carried across one specific capture, not a live grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SavedObject<I = HandleId> {
    capture: Capture,
    id: I,
}

impl<I: Copy> SavedObject<I> {
    /// Store the identity alongside the authenticated checkpoint and stream.
    pub const fn id(self) -> I {
        self.id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Capture(Account);

/// Modern roots and pre-collection slots belong to distinct domains.
#[derive(Clone, Copy)]
pub struct RestoredObjects {
    capture: Capture,
    legacy_slots: Option<u32>,
}

impl RestoredObjects {
    pub const fn new(checkpoint: &Checkpoint, legacy_slots: Option<u32>) -> Self {
        Self {
            capture: checkpoint.capture,
            legacy_slots,
        }
    }

    pub fn resolve(self, object: SavedObject) -> Option<HandleId> {
        (self.capture == object.capture && self.legacy_slots.is_none()).then_some(object.id)
    }

    pub fn legacy(self, object: SavedObject<ObjectId>) -> Option<ObjectId> {
        (self.capture == object.capture && object.id.index() < self.legacy_slots?)
            .then_some(object.id)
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
    integers: Option<BigIntId>,
    host: &'a H,
    output: Option<Output<'a, W>>,
    live: &'a Budget,
    status: Result<(), Stop>,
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
            integers: None,
            host,
            output: Some(Output { writer, bytes: 0 }),
            status: Ok(()),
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

    /// Storage emitted into this stream must be charged to this meter.
    pub const fn budget(&self) -> &Budget {
        self.live
    }

    /// Only the realm holding the lease may attach its live object domain.
    pub fn finish_realm(
        self,
        owner: &RootIssuer,
        roots: u64,
    ) -> Result<CapturedCheckpoint, SnapshotError<H::Error, W::Error>> {
        owner.account.check(self.live)?;
        Ok(CapturedCheckpoint {
            checkpoint: self.finish()?,
            table: owner.table,
            roots,
        })
    }

    pub const fn spent_fuel(&self) -> usize {
        self.live.used(Resource::Fuel)
    }

    pub fn finish(mut self) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>> {
        self.check()?;
        self.end()?;
        let output = self.output.ok_or(SnapshotError::Incomplete)?;
        Ok(Checkpoint::record(self.host, self.live, output.bytes).map_err(Fault::widen)?)
    }

    pub fn check(&mut self) -> Result<(), SnapshotError<H::Error, W::Error>> {
        poll(self.host, &mut self.status)?;
        Ok(())
    }

    fn write(&mut self, atom: Atom) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.check()?;
        let output = self.output.take().ok_or(SnapshotError::Incomplete)?;
        let Some(bytes) = output.bytes.checked_add(atom.width()) else {
            self.status = Err(Stop::Overflow);
            return Err(Stop::Overflow.into());
        };
        let written = output.write(atom, bytes).map_err(SnapshotError::Codec)?;
        self.check()?;
        self.output = Some(written);
        Ok(())
    }

    fn structure(&mut self, event: Structure) -> Result<(), SnapshotError<H::Error, W::Error>> {
        self.status?;
        let output = self.output.take().ok_or(SnapshotError::Incomplete)?;
        if let Some(report) = W::STRUCTURE {
            self.check()?;
            report(output.writer, event).map_err(SnapshotError::Codec)?;
            self.check()?;
        }
        self.output = Some(output);
        Ok(())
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

    pub fn bind_integers(
        &mut self,
        space: Option<BigIntSpace>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>> {
        if self.integers.is_some_and(|id| !id.belongs_to(space)) {
            return Err(SnapshotError::Invalid);
        }
        self.integers = Some(space.map_or(BigIntId::ZERO, |owner| owner.id(1)));
        Ok(())
    }

    pub fn integer_index(
        &mut self,
        id: BigIntId,
    ) -> Result<u32, SnapshotError<H::Error, W::Error>> {
        if id != BigIntId::ZERO {
            if self
                .integers
                .is_some_and(|previous| !previous.same_space(id))
            {
                return Err(SnapshotError::Invalid);
            }
            self.integers = Some(id);
        }
        Ok(id.index())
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
            Value::BigInt(id) => (8, "bigint_id", self.integer_index(id)?),
        };
        self.named_u8("tag", tag)?;
        self.named_u32(name, index)
    }
}

/// A writer and its committed logical extent. A refusal may occur in
/// the middle of an atom, so only a successful write returns the pair.
struct Output<'a, W> {
    writer: &'a mut W,
    bytes: usize,
}

impl<W: Writer> Output<'_, W> {
    fn write(self, atom: Atom, bytes: usize) -> Result<Self, W::Error> {
        self.writer.write(atom)?;
        Ok(Self { bytes, ..self })
    }
}

// The two v35 realm writers always re-exported every retained program in
// their own bytecode format, including programs imported from older caches.
// Program headers precede all fields and stores that differ between writers.
#[derive(Clone, Copy, PartialEq)]
enum ProgramWriter {
    Standard,
    First35,
    Owned35,
    Owned36,
    Owned37,
    Disposal35,
}

pub struct Decoder<'a, H, R> {
    integers: BigIntSpace,
    integers_claimed: bool,
    program_writer: ProgramWriter,
    host: &'a H,
    reader: Option<&'a mut R>,
    status: Result<(), Stop>,
    remaining: usize,
    checkpoint: &'a Checkpoint,
    receiver: Account,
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
    ) -> Result<(Self, OwnedBudget), SnapshotError<H::Error, R::Error>> {
        if !matches!(checkpoint.provenance, Provenance::Embedded) {
            return Err(SnapshotError::Version);
        }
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
    ) -> Result<(Self, OwnedBudget), SnapshotError<H::Error, R::Error>> {
        let (mut stream, budget) = Self::open(host, reader, checkpoint, ceiling)?;
        stream.begin("realm")?;
        let version = stream.named_u32("version")?;
        // Mirror ownership landed as v32. There was no v31 writer on main.
        if version == 31 {
            return Err(SnapshotError::Version);
        }
        stream.upgrades = UPGRADES.from(version).ok_or(SnapshotError::Version)?;
        stream.program_writer = match (version, checkpoint.provenance) {
            (35, Provenance::Embedded) => ProgramWriter::First35,
            (35, Provenance::Owned35) => ProgramWriter::Owned35,
            (_, Provenance::Embedded) => ProgramWriter::Standard,
            (36, Provenance::Owned36) => ProgramWriter::Owned36,
            (37, Provenance::Owned37) => ProgramWriter::Owned37,
            (_, Provenance::Owned35 | Provenance::Owned36 | Provenance::Owned37) => {
                return Err(SnapshotError::Version);
            }
        };
        Ok((stream, budget))
    }

    /// The trusted checkpoint defines the logical extent and resource limits
    /// even when the host chooses a different encoding for the next snapshot.
    fn open(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
    ) -> Result<(Self, OwnedBudget), SnapshotError<H::Error, R::Error>> {
        let mut budget = inherit(host, checkpoint.budget(), ceiling)?;
        let stream = Self {
            integers: BigIntSpace::fresh().ok_or(Fault::Overflow)?,
            integers_claimed: false,
            host,
            reader: Some(reader),
            receiver: budget.account().ok_or(Fault::Overflow)?,
            status: Ok(()),
            remaining: checkpoint.bytes,
            checkpoint,
            expected_memory: checkpoint.budget().used(Resource::MemoryBytes),
            upgrades: &[],
            program_writer: ProgramWriter::Standard,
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

    /// Read the writer discriminator from the authenticated program itself.
    /// The empty v35 realm is identical for both writers. A v35 program must
    /// select one layout consistently across the entire realm.
    pub fn bytecode_version(&mut self) -> Result<u32, SnapshotError<H::Error, R::Error>> {
        let previous = self.program_writer;
        let (version, writer) = self.decode_fields(|input| {
            let version = input.named_u32("bytecode_version")?;
            let writer = match (previous, version) {
                (ProgramWriter::Standard, _) => ProgramWriter::Standard,
                (ProgramWriter::Owned36 | ProgramWriter::Owned37, 25) => previous,
                (ProgramWriter::First35 | ProgramWriter::Owned35, 24) => ProgramWriter::Owned35,
                (ProgramWriter::First35 | ProgramWriter::Disposal35, 25) => {
                    ProgramWriter::Disposal35
                }
                _ => return Err(SnapshotError::Version),
            };
            Ok((version, writer))
        })?;
        self.program_writer = writer;
        Ok(version)
    }

    pub fn legacy_storage(&self) -> bool {
        !matches!(
            self.program_writer,
            ProgramWriter::Owned35 | ProgramWriter::Owned36 | ProgramWriter::Owned37
        ) && self.upgrades.contains(&Step::OwnedStorage)
    }

    pub fn legacy_disposal(&self) -> bool {
        self.program_writer == ProgramWriter::Owned35
            || self.upgrades.contains(&Step::SafeMigration)
    }

    pub fn requires_mirror_owner(&self) -> bool {
        self.upgrades.contains(&Step::ProtectedLocal)
    }

    pub fn legacy_gc(&self) -> bool {
        self.program_writer == ProgramWriter::Owned36 || self.upgrades.contains(&Step::OwnedRoots)
    }

    pub fn supports_host_bindings(&self) -> bool {
        self.program_writer != ProgramWriter::Owned37
            && !self.upgrades.contains(&Step::HostBindings)
    }

    pub fn supports_compact_roots(&self) -> bool {
        !self.upgrades.contains(&Step::ProtectedLocal)
    }

    pub fn legacy_adapter_origin(&self) -> bool {
        self.legacy_disposal()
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

    /// Retain the receiving host and payer for effects that require both
    /// complete accounting and a successful end-of-stream check.
    pub fn finish_restore(
        self,
        budget: &'a mut Budget,
    ) -> Result<CompletedRestore<'a, H>, SnapshotError<H::Error, R::Error>> {
        self.reconcile(budget)?;
        let host = self.host;
        self.finish()?;
        Ok(CompletedRestore { host, budget })
    }

    pub fn finish(mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.check()?;
        if self.remaining != 0 {
            return Err(SnapshotError::Incomplete);
        }
        self.end()?;
        let reader = self.reader.take().ok_or(SnapshotError::Incomplete)?;
        if reader.read().map_err(SnapshotError::Codec)?.is_some() {
            return Err(SnapshotError::Trailing);
        }
        self.check()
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

    /// Equal checkpoints still fund independent receiving instances.
    pub fn is_receiver(&self, account: Account) -> bool {
        self.receiver == account
    }

    /// Usage from the trusted checkpoint after migration. A restored section must
    /// charge the destination budget for its actual live records.
    pub const fn expected(&self, resource: Resource) -> usize {
        if matches!(resource, Resource::MemoryBytes) {
            self.expected_memory
        } else {
            self.checkpoint.budget().used(resource)
        }
    }

    /// v28 indexed parked frames. v35 binds rows to their backing allocation.
    /// Replace only the table's contribution to the checkpoint. The allocation
    /// still has to fit both the saved policy and the receiver's ceiling.
    pub fn require_frame_table<Unindexed, Indexed, Current>(
        &mut self,
        budget: &Budget,
        capacity: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>> {
        if self.upgrades.contains(&Step::IndexParkedFrames) {
            self.reprice_store::<Unindexed, Current>(budget, capacity)
        } else if self.legacy_storage() {
            self.reprice_store::<Indexed, Current>(budget, capacity)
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
        self.receiver.check(budget)?;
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
        // Matching counters alone could hide a different receiving ceiling.
        self.receiver.check(budget)?;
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
    /// A fresh borrow per callback prevents exchanging fields between
    /// decoders. A refused read cannot resume at an unknown codec offset.
    pub fn fields<T>(
        &mut self,
        read: impl FnOnce(&mut Fields<'_, H, R>) -> Result<T, FieldError>,
    ) -> Result<T, SnapshotError<H::Error, R::Error>> {
        self.check()?;
        self.decode_fields(|fields| {
            let record = read(fields)?;
            fields.traversal.check()?;
            Ok(record)
        })
    }

    /// Core field readers already poll around each codec loan. Only
    /// external record callbacks need their own entry and return polls.
    fn decode_fields<T>(
        &mut self,
        read: impl FnOnce(&mut Fields<'_, H, R>) -> Result<T, FieldError>,
    ) -> Result<T, SnapshotError<H::Error, R::Error>> {
        self.status?;
        let reader = self.reader.take().ok_or(SnapshotError::Incomplete)?;
        let mut fields = Fields {
            reader: Ok(Some(&mut *reader)),
            remaining: &mut self.remaining,
            traversal: Traversal {
                host: self.host,
                status: &mut self.status,
            },
        };
        let result = read(&mut fields);
        let accepted = fields.reader.map_err(SnapshotError::Codec)?;
        let record = result.map_err(FieldError::widen)?;
        (*fields.traversal.status)?;
        accepted.ok_or(SnapshotError::Incomplete)?;
        self.reader = Some(reader);
        Ok(record)
    }

    fn structure(&mut self, event: Structure) -> Result<(), SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| fields.structure(event))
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
        self.decode_fields(|fields| Fields::u8(fields))
    }

    pub fn u16(&mut self) -> Result<u16, SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| Fields::u16(fields))
    }

    pub fn u32(&mut self) -> Result<u32, SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| Fields::u32(fields))
    }

    pub fn u64(&mut self) -> Result<u64, SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| Fields::u64(fields))
    }

    pub fn flag(&mut self) -> Result<bool, SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| Fields::flag(fields))
    }

    pub fn size(&mut self) -> Result<usize, SnapshotError<H::Error, R::Error>> {
        self.decode_fields(|fields| Fields::size(fields))
    }

    /// Handles returned here are unresolved. Check their bounds and slot
    /// kinds before making the restored instance available to the embedder.
    pub fn value(&mut self) -> Result<Value, SnapshotError<H::Error, R::Error>> {
        let space = self.integers;
        self.decode_fields(|fields| fields.value(space))
    }

    pub fn boxed_integer(&mut self) -> Result<BigIntId, SnapshotError<H::Error, R::Error>> {
        Ok(self.integers.id(self.named_u32("boxed_bigint_id")?))
    }

    /// Only one table can adopt the numbering assigned to decoded values.
    pub const fn claim_integers(
        &mut self,
    ) -> Result<BigIntSpace, SnapshotError<H::Error, R::Error>> {
        if self.integers_claimed {
            return Err(SnapshotError::Invalid);
        }
        self.integers_claimed = true;
        Ok(self.integers)
    }
}

/// The receiver of a reconciled, fully consumed stream. Section-specific
/// link checks and host authentication remain the caller's responsibility.
pub struct CompletedRestore<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H: Host> CompletedRestore<'a, H> {
    /// Keep the reconciled charges intact until authorization ends.
    pub const fn receiver(&self) -> (&'a H, &Budget) {
        (self.host, self.budget)
    }

    pub fn check(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.check(self.host)
    }

    /// Consult the receiving host without lending the reconciled payer.
    pub fn check_grant(
        &mut self,
        capability: jillclimb_policy::Capability,
        granted: impl FnOnce(&H) -> bool,
    ) -> Result<(), Fault<Infallible>> {
        self.budget
            .check_grant(self.host, capability, || granted(self.host))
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
    // v38 binds parked frames, job slots and backing stores to their owners.
    // The stream is unchanged; the live allocations can have different sizes.
    OwnedStorage,
}

/// A single synchronous read borrows the framed stream and its cancellation state.
/// Nested parsers borrow this view even when the codec error is large.
pub struct Fields<'a, H, R: Reader> {
    reader: Result<Option<&'a mut R>, R::Error>,
    remaining: &'a mut usize,
    traversal: Traversal<'a, H>,
}

impl<H: Host, R: Reader> Fields<'_, H, R> {
    /// Return the reader only when the atom fits the trusted extent and
    /// its type and value match the requested field.
    fn read<T>(
        &mut self,
        decode: impl FnOnce(Atom) -> Result<T, SnapshotRecordError>,
    ) -> Result<T, FieldError> {
        self.traversal.check()?;
        let reader = self.reader.as_mut().map_err(|_| SnapshotError::Codec(()))?;
        let input = reader.take().ok_or(SnapshotError::Incomplete)?;
        if *self.remaining == 0 {
            return Err(SnapshotError::Incomplete);
        }
        let atom = match input.read() {
            Ok(Some(atom)) => atom,
            Ok(None) => return Err(SnapshotError::Incomplete),
            Err(error) => {
                self.reader = Err(error);
                return Err(SnapshotError::Codec(()));
            }
        };
        let remaining = self
            .remaining
            .checked_sub(atom.width())
            .ok_or(SnapshotError::Incomplete)?;
        let value = decode(atom)?;
        self.traversal.check()?;
        *self.remaining = remaining;
        *reader = Some(input);
        Ok(value)
    }

    fn structure(&mut self, event: Structure) -> Result<(), FieldError> {
        let reader = self.reader.as_mut().map_err(|_| SnapshotError::Codec(()))?;
        let input = reader.as_deref_mut().ok_or(SnapshotError::Incomplete)?;
        if let Some(report) = R::STRUCTURE {
            self.traversal.check()?;
            if let Err(error) = report(input, event) {
                self.reader = Err(error);
                return Err(SnapshotError::Codec(()));
            }
            self.traversal.check()?;
        }
        Ok(())
    }

    named_fields!(read_field, FieldError);

    pub fn u8(&mut self) -> Result<u8, FieldError> {
        self.read(|atom| match atom {
            Atom::U8(value) => Ok(value),
            Atom::U16(_) | Atom::U32(_) | Atom::U64(_) => Err(SnapshotRecordError::FieldType),
        })
    }

    pub fn u16(&mut self) -> Result<u16, FieldError> {
        self.read(|atom| match atom {
            Atom::U16(value) => Ok(value),
            Atom::U8(_) | Atom::U32(_) | Atom::U64(_) => Err(SnapshotRecordError::FieldType),
        })
    }

    pub fn u32(&mut self) -> Result<u32, FieldError> {
        self.read(|atom| match atom {
            Atom::U32(value) => Ok(value),
            Atom::U8(_) | Atom::U16(_) | Atom::U64(_) => Err(SnapshotRecordError::FieldType),
        })
    }

    pub fn u64(&mut self) -> Result<u64, FieldError> {
        self.read(|atom| match atom {
            Atom::U64(value) => Ok(value),
            Atom::U8(_) | Atom::U16(_) | Atom::U32(_) => Err(SnapshotRecordError::FieldType),
        })
    }

    pub fn flag(&mut self) -> Result<bool, FieldError> {
        self.read(|atom| match atom {
            Atom::U8(0) => Ok(false),
            Atom::U8(1) => Ok(true),
            Atom::U8(_) => Err(SnapshotRecordError::Flag),
            Atom::U16(_) | Atom::U32(_) | Atom::U64(_) => Err(SnapshotRecordError::FieldType),
        })
    }

    fn size(&mut self) -> Result<usize, FieldError> {
        usize::try_from(self.u64()?).map_err(|_| SnapshotRecordError::Size.into())
    }

    fn value(&mut self, integers: BigIntSpace) -> Result<Value, FieldError> {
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
            8 => Ok(Value::BigInt(integers.id(self.named_u32("bigint_id")?))),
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

fn inherit<H>(host: &H, old: &Budget, ceiling: &Policy) -> Result<OwnedBudget, Stop>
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
    for &resource in Resource::WORK {
        budget.spend(host, resource, old.used(resource))?;
    }
    Ok(budget)
}
