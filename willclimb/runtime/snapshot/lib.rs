//! Versioned logical records. The host chooses their on-disk representation.
#![no_std]
#![forbid(unsafe_code)]

/// Keep the unchecked host codecs private, including the end-of-stream probe.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod codec {
    use super::{Error, Host, Record, SnapshotError, SnapshotReader, SnapshotWriter, Task, add};

    /// Only a successful write on the original task returns the codec
    /// and its new extent. The callback itself can cancel the export.
    pub struct Writer<'a, H, W> {
        task: &'a Task<'a, H>,
        inner: &'a mut W,
        bytes: usize,
    }

    impl<'a, H: Host, W: SnapshotWriter> Writer<'a, H, W> {
        pub(super) const fn new(task: &'a Task<'a, H>, inner: &'a mut W) -> Self {
            Self {
                task,
                inner,
                bytes: 0,
            }
        }

        // A peer callback can set or clear the paying task's stop.
        pub(super) fn check(&mut self) -> Result<(), Error> {
            self.task.check()?;
            if self.inner.peer_cancelled() {
                return Err(Error::Cancelled);
            }
            self.task.check()
        }

        pub(super) fn write(mut self, record: Record<'_>) -> Result<Self, SnapshotError> {
            self.check()?;
            let bytes = add(self.bytes, record.width()?)?;
            self.inner.write(record)?;
            self.check()?;
            Ok(Self { bytes, ..self })
        }

        pub(super) fn finish(mut self) -> Result<(&'a Task<'a, H>, usize), SnapshotError> {
            self.check()?;
            Ok((self.task, self.bytes))
        }
    }

    pub struct Reader<'a, H, R> {
        host: &'a H,
        inner: &'a mut R,
    }

    impl<'a, H: Host, R: SnapshotReader> Reader<'a, H, R> {
        pub(super) const fn new(host: &'a H, inner: &'a mut R) -> Self {
            Self { host, inner }
        }

        pub(super) fn check(&self) -> Result<(), SnapshotError> {
            if self.host.cancelled() {
                return Err(Error::Cancelled.into());
            }
            Ok(())
        }

        pub(super) fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
            self.check()?;
            let record = self.inner.read()?;
            if self.host.cancelled() {
                return Err(Error::Cancelled.into());
            }
            Ok(record)
        }
    }
}

use core::ops::Deref;

use climb_credit::{Policy, Resource};
use willclimb_task::{Block, Error, Host, RestoreAccount, Task, add, ix};
use willclimb_types::{Data, Element, Item, Mode, PAGE_BYTES};
use willclimb_value::{Binding, Value};

pub use willclimb_types::{MemoryBounds, TableBounds};

// Version 14 retains import scratch capacity and immutable global inputs.
pub const SNAPSHOT_VERSION: u32 = 14;
const VALUE_WIDTH: usize = 17;

/// Synchronous codecs operate on memory only. The embedder bounds encoded
/// size and work, performs I/O separately and discards incomplete streams.
pub trait SnapshotWriter {
    /// A peer may retire its part of the checkpoint between two host loans.
    fn peer_cancelled(&mut self) -> bool {
        false
    }

    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError>;
}
pub trait SnapshotReader: Send {
    fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError>;
}

/// Only store and bridge snapshot operations and their codecs can reject
/// a version or a record that disagrees with the checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    Version,
    Identity,
    /// The original error, including cancellation, host denial or quota failure.
    Runtime(Error),
}
impl From<Error> for SnapshotError {
    fn from(error: Error) -> Self {
        Self::Runtime(error)
    }
}

/// Trusted state. Authenticate the checkpoint and its associated stream
/// together, and prevent rollback if reusing credit could confer authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint(CheckpointParts);

impl Checkpoint {
    /// Recover authenticated host metadata. The guest stream must still
    /// carry the same version and fit these counts and the new policy.
    pub const fn from_trusted_parts(parts: CheckpointParts) -> Result<Self, SnapshotError> {
        if parts.version != SNAPSHOT_VERSION {
            return Err(SnapshotError::Version);
        }
        // Only three or more scattered masks can cancel each other.
        let consistent = match (parts.unretired, parts.scattered) {
            (0, false) => parts.segment_positions == 0,
            (0 | 1, true) => false,
            (_, false) | (2, true) => parts.segment_positions != 0,
            (_, true) => true,
        };
        if !consistent {
            return Err(SnapshotError::Identity);
        }
        Ok(Self(parts))
    }

    pub const fn into_parts(self) -> CheckpointParts {
        self.0
    }
}

impl Deref for Checkpoint {
    type Target = CheckpointParts;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Fields for the host's persistence codec. These alone do not grant
/// authority to restore a store or retain modules in an extension.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointParts {
    pub version: u32,
    pub policy: Policy,
    pub fuel: usize,
    pub memory: usize,
    pub bytes: usize,
    /// Number of surviving nonempty active or declarative segments. Persist
    /// this word unchanged with the rest of the authenticated checkpoint.
    pub unretired: usize,
    /// Persist this position witness together with the segment count.
    pub segment_positions: u64,
    /// At least one retired nonempty non-passive slot separates two survivors.
    pub scattered: bool,
}

/// Count nonempty, non-passive declarations in order. The first 64 masks
/// are a bitmap. Multiplication by x modulo the primitive CRC-64/Jones
/// polynomial is reversible and has period `u64::MAX`. Thus any 64 consecutive
/// slots are independent, and moving any one survivor changes the result.
/// An uninterrupted run of k survivors starting at i contributes
/// x^i (x^k + 1) / (x + 1), nonzero and unique in i for fixed k.
/// Each count costs eight bytes, keeping k below the period. Scattered
/// positions can still collide. Authenticate the complete stream.
#[derive(Clone, Copy)]
struct Positions {
    run: Run,
    mask: u64,
    remaining: u64,
}

impl Positions {
    const POLYNOMIAL: u64 = 0xad93_d235_94c9_35a9;

    const fn new(remaining: u64) -> Self {
        Self {
            run: Run::Before,
            mask: 1,
            remaining,
        }
    }

    const fn visit(&mut self, live: bool) {
        self.run = match (self.run, live) {
            (Run::Before, true) => Run::Inside,
            (Run::Inside, false) => Run::After,
            (Run::After, true) => Run::Scattered,
            (state, _) => state,
        };
        if live {
            self.remaining ^= self.mask;
        }
        let high = self.mask.leading_zeros() == 0;
        self.mask <<= 1;
        if high {
            self.mask ^= Self::POLYNOMIAL;
        }
    }
}

#[derive(Clone, Copy)]
enum Run {
    Before,
    Inside,
    After,
    Scattered,
}

/// The mode and the full extent come from the same module declaration.
/// An empty extent is encoded as dropped and needs no position marker.
pub enum Segment<'a> {
    Data(&'a Data),
    Element(&'a Element),
}

impl Segment<'_> {
    const fn extent(self) -> (usize, bool) {
        let (mode, len) = match self {
            Self::Data(d) => (d.mode, d.bytes.len),
            Self::Element(e) => (e.mode(), e.items.len),
        };
        (len, len != 0 && !matches!(mode, Mode::Passive))
    }
}

/// A module can be instantiated normally or describe a host-created global.
/// The same image may be used for both in one store.
#[derive(Clone, Copy)]
pub enum GlobalOrigin {
    Module,
    Host,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Record<'a> {
    Count(usize),
    Value(Value),
    Bytes(&'a [u8]),
    Binding(Binding),
}
impl Record<'_> {
    pub fn width(&self) -> Result<usize, Error> {
        match self {
            Self::Count(_) => Ok(8),
            Self::Value(_) => Ok(VALUE_WIDTH),
            Self::Bytes(b) => add(8, b.len()),
            Self::Binding(_) => Ok(9),
        }
    }
}

/// Loan the task until the last record commits. The checkpoint is
/// derived from this task only after the entire export succeeds.
pub struct Output<'a, H, W> {
    records: Option<codec::Writer<'a, H, W>>,
    unretired: usize,
    positions: Positions,
}

impl<'a, H: Host, W: SnapshotWriter> Output<'a, H, W> {
    pub fn new(task: &'a Task<'a, H>, writer: &'a mut W) -> Result<Self, SnapshotError> {
        let mut out = Self {
            records: Some(codec::Writer::new(task, writer)),
            unretired: 0,
            positions: Positions::new(0),
        };
        out.count(ix(SNAPSHOT_VERSION)?)?;
        Ok(out)
    }

    pub fn finish(self) -> Result<Checkpoint, SnapshotError> {
        let (task, bytes) = self.records.ok_or(SnapshotError::Identity)?.finish()?;
        Ok(Checkpoint(CheckpointParts {
            version: SNAPSHOT_VERSION,
            policy: task.policy().clone(),
            fuel: task.spent(),
            memory: task.live(),
            bytes,
            unretired: self.unretired,
            segment_positions: self.positions.remaining,
            scattered: matches!(self.positions.run, Run::Scattered),
        }))
    }

    /// Retire a stopped capture before the next host loan can resume it.
    pub fn check_peer(&mut self) -> Result<(), Error> {
        let writer = self.records.as_mut().ok_or(Error::InvalidState)?;
        if let Err(error) = writer.check() {
            self.records = None;
            return Err(error);
        }
        Ok(())
    }

    pub fn put(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        let records = self.records.take().ok_or(SnapshotError::Identity)?;
        self.records = Some(records.write(record)?);
        Ok(())
    }

    pub fn count(&mut self, n: usize) -> Result<(), SnapshotError> {
        self.put(Record::Count(n))
    }
    pub fn segment(&mut self, segment: Segment<'_>, dropped: bool) -> Result<(), SnapshotError> {
        let (declared, tracked) = segment.extent();
        self.count(if dropped { 0 } else { declared })?;
        if tracked {
            if !dropped {
                self.unretired = add(self.unretired, 1)?;
            }
            self.positions.visit(!dropped);
        }
        Ok(())
    }

    pub fn values(&mut self, v: &[Value]) -> Result<(), SnapshotError> {
        for value in v {
            self.put(Record::Value(*value))?;
        }
        Ok(())
    }
}

/// An image is defined once, then referenced by its first instance.
pub enum Image<'a> {
    Binary(&'a [u8]),
    First(usize),
}

/// A saved host key is never a live import.
pub struct Revoked(u32);

/// Raw values can initialize only global imports. Host calls must be
/// explicitly authorized again on the receiving store.
pub enum Import {
    Immutable(u32, Value),
    Alias(willclimb_value::Extern),
    Host(Revoked),
}

impl Revoked {
    /// The host may deny the import or replace the key.
    pub fn authorize(self, grant: impl FnOnce(u32) -> Option<u32>) -> Result<Binding, Error> {
        grant(self.0).map(Binding::Host).ok_or(Error::Unlinkable)
    }
}

/// A fresh verification budget and the stream extent it admits.
/// A catalog can precede the store header in the same codec.
pub struct Verification<'h, H> {
    task: Task<'h, H>,
    saved_fuel: usize,
    unretired: usize,
    positions: u64,
    scattered: bool,
    bytes: usize,
}

impl<'h, H: Host> Verification<'h, H> {
    pub fn new(host: &'h H, mut policy: Policy, checkpoint: &Checkpoint) -> Result<Self, Error> {
        for &resource in Resource::ALL {
            policy.set(
                resource,
                policy
                    .limit(resource)
                    .min(checkpoint.policy.limit(resource)),
            );
        }
        let task = Task::restoring(host, policy, checkpoint.fuel, checkpoint.memory)?;
        Ok(Self {
            task,
            saved_fuel: checkpoint.fuel,
            unretired: checkpoint.unretired,
            positions: checkpoint.segment_positions,
            scattered: checkpoint.scattered,
            bytes: checkpoint.bytes,
        })
    }

    pub const fn policy(&self) -> &Policy {
        self.task.policy()
    }

    pub const fn host(&self) -> &'h H {
        self.task.host()
    }

    /// Reject incompatible versions before exposing any store record.
    pub fn open<'r, R>(
        mut self,
        reader: &'r mut R,
    ) -> Result<(Input<'r, H, R>, Task<'h, H>), SnapshotError>
    where
        'h: 'r,
        R: SnapshotReader,
    {
        let mut input = Input {
            account: self.task.restore_account()?,
            saved_fuel: self.saved_fuel,
            unretired: self.unretired,
            positions: Positions::new(self.positions),
            scattered: self.scattered,
            remaining: Some(self.bytes),
            reader: codec::Reader::new(self.task.host(), reader),
        };
        if input.count()? != ix(SNAPSHOT_VERSION)? {
            return Err(SnapshotError::Version);
        }
        Ok((input, self.task))
    }
}

/// A refused or malformed record may already have advanced the codec.
/// Return the remaining extent only after a complete, typed read.
pub struct Input<'a, H, R> {
    account: RestoreAccount,
    saved_fuel: usize,
    unretired: usize,
    positions: Positions,
    scattered: bool,
    remaining: Option<usize>,
    reader: codec::Reader<'a, H, R>,
}

impl<'a, H: Host, R: SnapshotReader> Input<'a, H, R> {
    /// Budget, extent and stream version belong to one authenticated
    /// checkpoint. Admit its policy and header before exposing any records.
    pub fn new<'h>(
        host: &'h H,
        reader: &'a mut R,
        checkpoint: &Checkpoint,
        policy: Policy,
    ) -> Result<(Self, Task<'h, H>), SnapshotError>
    where
        'h: 'a,
    {
        Verification::new(host, policy, checkpoint)?.open(reader)
    }

    fn take<'r, T>(
        &'r mut self,
        decode: impl FnOnce(Record<'r>, &mut usize) -> Option<T>,
    ) -> Result<T, SnapshotError> {
        let (tail, value) = self.take_pending(decode)?;
        tail.commit();
        Ok(value)
    }

    fn take_pending<'r, T>(
        &'r mut self,
        decode: impl FnOnce(Record<'r>, &mut usize) -> Option<T>,
    ) -> Result<(Tail<'r>, T), SnapshotError> {
        let remaining = self.remaining.take().ok_or(SnapshotError::Identity)?;
        let r = self.reader.read()?.ok_or(SnapshotError::Identity)?;
        let remaining = remaining
            .checked_sub(r.width()?)
            .ok_or(SnapshotError::Identity)?;
        let value = decode(r, &mut self.saved_fuel).ok_or(SnapshotError::Identity)?;
        Ok((
            Tail {
                cursor: &mut self.remaining,
                remaining,
            },
            value,
        ))
    }
    pub fn count(&mut self) -> Result<usize, SnapshotError> {
        self.take(|r, _| {
            if let Record::Count(n) = r {
                Some(n)
            } else {
                None
            }
        })
    }
    /// Interning each new wrapper paid to scan every preceding address.
    /// Repeated conversions can only increase the actual cost.
    pub fn wrapper_count(&mut self) -> Result<WrapperCount, SnapshotError> {
        self.take(|r, left| {
            let Record::Count(n) = r else { return None };
            if n > 1 {
                let odd = if n.is_multiple_of(2) {
                    n.checked_sub(1)?
                } else {
                    n
                };
                let pairs = n.checked_div(2)?.checked_mul(odd)?;
                *left = left.checked_sub(pairs)?;
            }
            Some(WrapperCount(n))
        })
    }

    /// Each defined memory paid for the initial bytes and every new
    /// suffix. Every successful growth also paid for an instruction or
    /// host call, even for zero delta. Imported aliases have no record.
    pub fn memory<'r, 'h>(
        &'r mut self,
        task: &'r mut Task<'h, H>,
        bounds: MemoryBounds,
    ) -> Result<MemoryRecords<'r, 'h, H>, SnapshotError> {
        self.account.check(task)?;
        let minimum = usize::try_from(bounds.minimum())
            .ok()
            .and_then(|pages| pages.checked_mul(PAGE_BYTES))
            .ok_or(Error::Overflow)?;
        let bound = self.take(|r, _| match r {
            Record::Count(0) => Some(false),
            Record::Count(1) => Some(true),
            Record::Count(_) | Record::Value(_) | Record::Bytes(_) | Record::Binding(_) => None,
        })?;
        let epoch = self.take(|r, budget| {
            let Record::Count(n) = r else { return None };
            *budget = budget.checked_sub(n)?;
            Some(n)
        })?;
        let binding = if bound {
            let owner = self.take(|r, _| {
                let Record::Count(n) = r else { return None };
                u32::try_from(n).ok()
            })?;
            let id = self.take(|r, _| {
                let Record::Count(n) = r else { return None };
                climb_mirror::MirrorId::new(owner, u32::try_from(n).ok()?)
            })?;
            let binding = MirrorBinding {
                id,
                epoch: self.count()?,
                len: self.count()?,
            };
            Some((binding, self.count()?..self.count()?))
        } else {
            None
        };
        let (tail, (epoch, bytes)) = self.take_pending(|r, budget| {
            let Record::Bytes(bytes) = r else { return None };
            if epoch == 0 && bytes.len() != minimum {
                return None;
            }
            *budget = block_budget(*budget, minimum, bytes.len())?;
            if let Some((mirror, pending)) = &binding
                && (mirror.epoch > epoch
                    || mirror.len > bytes.len()
                    || mirror.len < minimum
                    || !mirror.len.is_multiple_of(PAGE_BYTES)
                    || (!bounds.shared() && !mirror.id.is_original())
                    || (mirror.epoch == epoch && mirror.len != bytes.len())
                    || (mirror.epoch == 0 && (mirror.len != minimum || !mirror.id.is_original()))
                    || bytes.get(pending.clone()).is_none())
            {
                return None;
            }
            // A strictly intermediate mirror witnessed a second positive
            // growth. Its old prefix is distinct from the defining minimum.
            if let Some((mirror, _)) = &binding
                && minimum < mirror.len
                && mirror.len < bytes.len()
            {
                *budget = budget.checked_sub(mirror.len)?;
            }
            Some((InitialEpoch { epoch, binding }, bytes))
        })?;
        let pages = bytes
            .len()
            .checked_div(PAGE_BYTES)
            .ok_or(SnapshotError::Identity)?;
        if !bytes.len().is_multiple_of(PAGE_BYTES) || !bounds.contains(pages) {
            return Err(SnapshotError::Identity);
        }
        // The mirror is a page-aligned prefix. The same limit admits both
        // extents without another policy read that could clear a stop.
        check_limit(task, |host| {
            host.limits().is_some_and(|l| pages > l.memory_pages)
        })?;
        Ok(MemoryRecords {
            task,
            tail,
            epoch,
            bytes,
        })
    }

    /// A host override carries its issuing instance before the value.
    pub fn global(&mut self, owner: usize) -> Result<(GlobalOrigin, Value), SnapshotError> {
        let value = self.take(|r, _| match r {
            Record::Value(v) => Some(Some(v)),
            Record::Count(i) if i == owner => Some(None),
            Record::Count(_) | Record::Bytes(_) | Record::Binding(_) => None,
        })?;
        match value {
            Some(v) => Ok((GlobalOrigin::Module, v)),
            None => Ok((GlobalOrigin::Host, self.value()?)),
        }
    }

    /// A normal initialization leaves no live non-passive segments. Even
    /// computed offsets cannot justify extra extents in a damaged stream.
    pub fn dropped(&mut self, segment: Segment<'_>) -> Result<bool, SnapshotError> {
        let (declared, tracked) = segment.extent();
        let mut left = self.unretired;
        let mut positions = self.positions;
        let scattered = self.scattered;
        let dropped = self.take(|record, _| {
            let Record::Count(len) = record else {
                return None;
            };
            if len != 0 && len != declared {
                return None;
            }
            if tracked {
                if len != 0 {
                    left = left.checked_sub(1)?;
                }
                positions.visit(len != 0);
            }
            if left == 0
                && (positions.remaining != 0
                    || matches!(positions.run, Run::Scattered) != scattered)
            {
                return None;
            }
            Some(len == 0)
        })?;
        self.positions = positions;
        self.unretired = left;
        Ok(dropped)
    }

    pub fn value(&mut self) -> Result<Value, SnapshotError> {
        self.take(|r, _| {
            if let Record::Value(v) = r {
                Some(v)
            } else {
                None
            }
        })
    }
    /// Every allocated GC field and exception argument cost one unit
    /// before publication. Admit their joint cost and exact record extent
    /// before exposing any values. An incomplete payload retires the input.
    pub fn payload(&mut self, len: usize) -> Result<PayloadRecords<'_, 'a, H, R>, SnapshotError> {
        let remaining = self.take_values(len)?;
        self.saved_fuel = self
            .saved_fuel
            .checked_sub(len)
            .ok_or(SnapshotError::Identity)?;
        Ok(PayloadRecords {
            input: self,
            remaining: Some(remaining),
            unread: len,
        })
    }

    // Refuse impossible counts before a caller can query host limits or
    // reserve storage. Leave the reader retired until all values arrive.
    fn take_values(&mut self, len: usize) -> Result<usize, SnapshotError> {
        let remaining = self.remaining.take().ok_or(SnapshotError::Identity)?;
        let width = len
            .checked_mul(VALUE_WIDTH)
            .ok_or(SnapshotError::Identity)?;
        if width > remaining {
            return Err(SnapshotError::Identity);
        }
        Ok(remaining)
    }

    pub fn image(&mut self) -> Result<Image<'_>, SnapshotError> {
        self.take(|r, _| match r {
            Record::Bytes(bytes) => Some(Image::Binary(bytes)),
            Record::Count(first) => Some(Image::First(first)),
            Record::Value(_) | Record::Binding(_) => None,
        })
    }
    pub fn binding(&mut self, item: Item) -> Result<Import, SnapshotError> {
        self.take(|r, _| match (item, r) {
            (Item::Global(index), Record::Value(value)) => Some(Import::Immutable(index, value)),
            (Item::Func(_), Record::Binding(Binding::Host(key))) => {
                Some(Import::Host(Revoked(key)))
            }
            (_, Record::Binding(Binding::Store(alias))) => Some(Import::Alias(alias)),
            (
                _,
                Record::Count(_)
                | Record::Bytes(_)
                | Record::Value(_)
                | Record::Binding(Binding::Host(_)),
            ) => None,
        })
    }
    pub fn bytes(&mut self) -> Result<&[u8], SnapshotError> {
        self.take(|r, _| {
            if let Record::Bytes(b) = r {
                Some(b)
            } else {
                None
            }
        })
    }
    /// Each defined table paid for its cells. A table larger than its
    /// minimum also paid for at least one growth instruction or host call.
    pub fn table<'r, 'h>(
        &'r mut self,
        task: &'r mut Task<'h, H>,
        bounds: TableBounds,
    ) -> Result<TableRecords<'r, 'a, 'h, H, R>, SnapshotError> {
        // Both halves of open can move independently. Check before the
        // codec advances, then hold this task until commit or abandonment.
        self.account.check(task)?;
        let minimum = usize::try_from(bounds.minimum()).map_err(|_| Error::Overflow)?;
        let count = self.take(|r, budget| {
            let Record::Count(n) = r else { return None };
            *budget = block_budget(*budget, minimum, n)?.checked_sub(usize::from(n > minimum))?;
            Some(n)
        })?;
        // Dropping or forgetting a pending table must retire the reader.
        let remaining = self.take_values(count)?;
        if !bounds.contains(count) {
            return Err(SnapshotError::Identity);
        }
        check_limit(task, |host| {
            host.limits().is_some_and(|l| count > l.table_elements)
        })?;
        Ok(TableRecords {
            task,
            values: PayloadRecords {
                input: self,
                remaining: Some(remaining),
                unread: count,
            },
        })
    }
    pub fn end(mut self) -> Result<(), SnapshotError> {
        let remaining = self.remaining.ok_or(SnapshotError::Identity)?;
        if remaining != 0
            || self.unretired != 0
            || self.positions.remaining != 0
            || self.reader.read()?.is_some()
        {
            return Err(SnapshotError::Identity);
        }
        Ok(())
    }
}

/// Only a committed record returns the remaining extent to the cursor.
struct Tail<'r> {
    cursor: &'r mut Option<usize>,
    remaining: usize,
}

impl Tail<'_> {
    const fn commit(self) {
        *self.cursor = Some(self.remaining);
    }
}

/// The borrowed codec bytes, their admitted history and their only payer.
/// Abandonment, even before polling restore, leaves the input retired.
pub struct MemoryRecords<'r, 'h, H: Host> {
    task: &'r mut Task<'h, H>,
    tail: Tail<'r>,
    epoch: InitialEpoch,
    bytes: &'r [u8],
}

impl<H: Host> MemoryRecords<'_, '_, H> {
    pub async fn restore(self) -> Result<(InitialEpoch, Block<H, u8>), SnapshotError> {
        let block = Block::reserve(self.task, self.bytes.len())
            .await?
            .initialize(0)?
            .copy(self.bytes)?;
        self.tail.commit();
        Ok((self.epoch, block))
    }
}

/// Only the declared fields may be read until this record is complete.
pub struct PayloadRecords<'r, 'a, H: Host, R: SnapshotReader> {
    input: &'r mut Input<'a, H, R>,
    remaining: Option<usize>,
    unread: usize,
}

impl<H: Host, R: SnapshotReader> PayloadRecords<'_, '_, H, R> {
    pub fn value(&mut self) -> Result<Value, SnapshotError> {
        self.unread = self.unread.checked_sub(1).ok_or(SnapshotError::Identity)?;
        self.input.remaining = self.remaining.take();
        let value = self.input.value()?;
        self.remaining = self.input.remaining.take();
        Ok(value)
    }

    pub const fn finish(self) -> Result<(), SnapshotError> {
        if self.unread != 0 || self.remaining.is_none() {
            return Err(SnapshotError::Identity);
        }
        self.input.remaining = self.remaining;
        Ok(())
    }
}

/// The next table and the extent admitted against this checkpoint's saved fuel.
pub struct TableRecords<'r, 'a, 'h, H: Host, R: SnapshotReader> {
    task: &'r mut Task<'h, H>,
    values: PayloadRecords<'r, 'a, H, R>,
}

impl<H: Host, R: SnapshotReader> TableRecords<'_, '_, '_, H, R> {
    pub const fn count(&self) -> usize {
        self.values.unread
    }

    /// A later host append may reorder a prefix. Decode into one checked
    /// view and keep the reader retired through the final cancellation check.
    pub async fn restore(self) -> Result<Block<H, Value>, SnapshotError> {
        let Self { task, mut values } = self;
        let slots = Block::reserve(task, values.unread)
            .await?
            .stage(Value::I32(0))?;
        let table = slots.decode(|| values.value())?;
        // The exact block extent consumed every declared value successfully.
        values.finish()?;
        Ok(table)
    }
}

/// Wrapper scans admitted once against the same history as memory growth.
pub struct WrapperCount(usize);

impl WrapperCount {
    pub const fn into_count(self) -> usize {
        self.0
    }
}

/// A new memory or one admitted against the checkpoint's saved fuel.
pub struct InitialEpoch {
    epoch: usize,
    binding: Option<(MirrorBinding, core::ops::Range<usize>)>,
}

impl InitialEpoch {
    pub const NEW: Self = Self {
        epoch: 0,
        binding: None,
    };

    pub const fn binding(&self) -> Option<MirrorBinding> {
        match &self.binding {
            None => None,
            Some((binding, _)) => Some(*binding),
        }
    }

    pub const fn into_parts(self) -> (usize, Option<(MirrorBinding, core::ops::Range<usize>)>) {
        (self.epoch, self.binding)
    }
}

#[derive(Clone, Copy)]
pub struct MirrorBinding {
    pub id: climb_mirror::MirrorId,
    pub epoch: usize,
    pub len: usize,
}

fn check_limit<H>(task: &Task<'_, H>, exceeded: impl FnOnce(&H) -> bool) -> Result<(), Error>
where
    H: Host,
{
    task.check()?;
    let denied = exceeded(task.host());
    task.check()?;
    if denied {
        return Err(Error::Limit(Resource::MemoryBytes));
    }
    Ok(())
}

// Block::grow charges the old prefix before requesting either an in-place
// suffix or a replacement. A larger block paid at least the minimum once,
// in addition to initializing all its cells. A zero delta pays no prefix.
fn block_budget(left: usize, minimum: usize, count: usize) -> Option<usize> {
    let left = left.checked_sub(count)?;
    if count > minimum {
        return left.checked_sub(minimum);
    }
    Some(left)
}
