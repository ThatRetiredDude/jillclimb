//! Typed, format-independent snapshot streams. The checkpoint is trusted
//! embedder state. It must never be reconstructed from untrusted guest data.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;

use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Policy, Resource, Stop};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

/// The sole supported realm stream version.
/// Version 33 adds job sources, trusted adapters and suspended adapter
/// tail callers. Mirror owners and pending writes from v32 are preserved.
pub const SNAPSHOT_VERSION: u32 = 33;

/// A codec must bound its own encoded size and work. Discard partial output
/// unless export returns a checkpoint.
pub trait Writer {
    type Error: Error + 'static;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error>;
}

/// Return `None` only at the end of the stream. A partial encoded field
/// must produce a codec error. The codec must check framing and bound
/// encoded size and decoding work, including decompression.
pub trait Reader: Send {
    type Error: Error + 'static;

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
        stream.u32(version)?;
        Ok(stream)
    }

    /// Frame a complete realm using the current snapshot version.
    pub fn realm(
        host: &'a H,
        writer: &'a mut W,
        live: &'a Budget,
        parked: usize,
    ) -> Result<Self, SnapshotError<H::Error, W::Error>> {
        Self::with_suspensions(host, writer, live, SNAPSHOT_VERSION, parked)
    }

    pub fn finish(mut self) -> Result<Checkpoint, SnapshotError<H::Error, W::Error>> {
        self.check()?;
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
    status: Result<(), Stop>,
    remaining: usize,
    checkpoint: &'a Checkpoint,
}

impl<'a, H: Host, R: Reader> Decoder<'a, H, R> {
    /// The returned budget belongs to the new, still isolated instance.
    /// The trusted checkpoint defines the logical extent of the stream.
    pub fn new(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
        version: u32,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        let budget = inherit(host, &checkpoint.budget, ceiling)?;
        let mut stream = Self {
            host,
            reader,
            status: Ok(()),
            remaining: checkpoint.bytes,
            checkpoint,
        };
        match stream.fields(|fields| fields.check_header(version)) {
            Ok(()) => Ok((stream, budget)),
            Err(error) => Err(error),
        }
    }

    /// Require the current realm version before restoring any sections.
    pub fn realm(
        host: &'a H,
        reader: &'a mut R,
        checkpoint: &'a Checkpoint,
        ceiling: &Policy,
    ) -> Result<(Self, Budget), SnapshotError<H::Error, R::Error>> {
        Self::new(host, reader, checkpoint, ceiling, SNAPSHOT_VERSION)
    }

    pub fn finish(mut self) -> Result<(), SnapshotError<H::Error, R::Error>> {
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

    /// Usage recorded by the trusted checkpoint. A restored section must
    /// charge the destination budget for its actual live records.
    pub const fn expected(&self, resource: Resource) -> usize {
        self.checkpoint.budget.used(resource)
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

/// A single synchronous read borrows the framed stream and its cancellation state.
/// Nested parsers borrow this view even when the codec error is large.
pub struct Fields<'a, H, R: Reader> {
    reader: &'a mut R,
    remaining: &'a mut usize,
    traversal: Traversal<'a, H>,
    codec: Option<R::Error>,
}

impl<H: Host, R: Reader> Fields<'_, H, R> {
    fn check_header(&mut self, version: u32) -> Result<(), FieldError> {
        if self.u32()? != version {
            return Err(SnapshotError::Version);
        }
        Ok(())
    }

    fn check_end(&mut self) -> Result<(), FieldError> {
        self.traversal.check()?;
        if *self.remaining != 0 {
            return Err(SnapshotError::Incomplete);
        }
        if self.next_atom()?.is_some() {
            return Err(SnapshotError::Trailing);
        }
        self.traversal.check()?;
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
        self.traversal.check()?;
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
