//! A host-owned shared data block. An exclusive initial borrow fixes its
//! physical extent and prevents any non-atomic access through aliasing slices.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::ops::Range;
use core::ptr;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use climb_identity::{Identity, Issuer};
use jillclimb_policy::{Budget, Cancellation, Capability, Fault, Stop};
use jillclimb_shared_lane::Lane;
use jillclimb_shared_wait::{Place, WaitBlock, WaitQueue};
use jillclimb_typed_array::Buffer;

pub use jillclimb_shared_binding::{BindingError, SharedId};

/// Host-owned source of non-recycled shared block identities. A grant can
/// outlive the block, so the issuer's address must remain reserved.
#[derive(Default)]
pub struct SharedBlocks(Issuer);

impl SharedBlocks {
    pub const fn new() -> Self {
        Self(Issuer::new())
    }
}

/// The host creates a block once, before distributing references to agents.
/// The host owns the storage. Each binding also charges its full size to the
/// receiving instance, including the header and all currently inactive bytes.
pub struct SharedMemory<'a> {
    identity: Identity,
    initial: Buffer,
    length: AtomicUsize,
    backing: Backing<'a>,
}

impl<'a> SharedMemory<'a> {
    /// Supply exactly ceil(maximum / 8) words, or ceil(length / 8) for a
    /// fixed block. Failed validation leaves the storage untouched.
    pub fn new(
        issuer: &'static SharedBlocks,
        words: &'a mut [AtomicU64],
        length: usize,
        maximum: Option<usize>,
    ) -> Result<Self, SharedError> {
        Self::initialize(issuer, words, length, maximum, &[])
    }

    /// Initialize a fresh block from private data before granting access.
    /// The exclusive borrow prevents publication into a live shared block.
    pub fn from_bytes(
        issuer: &'static SharedBlocks,
        words: &'a mut [AtomicU64],
        data: &[u8],
        maximum: Option<usize>,
    ) -> Result<Self, SharedError> {
        Self::initialize(issuer, words, data.len(), maximum, data)
    }

    fn initialize(
        issuer: &'static SharedBlocks,
        words: &'a mut [AtomicU64],
        length: usize,
        maximum: Option<usize>,
        data: &[u8],
    ) -> Result<Self, SharedError> {
        let initial = Buffer::shared(length, maximum).map_err(|_| SharedError::InvalidLength)?;
        if words.len() != Self::word_count(initial) {
            return Err(SharedError::Capacity);
        }
        let identity = issuer.0.issue().ok_or(SharedError::IdentityExhausted)?;
        // Zero inactive bytes as well. Growth must never overwrite bytes
        // published by a competing agent, including a partial final word.
        let mut chunks = data.chunks(8);
        for word in &mut *words {
            *word.get_mut() = chunks.next().map_or(0, bits);
        }
        Ok(Self {
            identity,
            initial,
            length: AtomicUsize::new(length),
            backing: Backing::Plain(words),
        })
    }

    /// Attach one waiter list service before distributing references.
    /// Earlier grants did not pay for this service and must cease to resolve.
    pub fn with_waiters(mut self, queue: &'a WaitQueue<'a>) -> Result<Self, SharedError> {
        self.identity = self
            .identity
            .renew()
            .ok_or(SharedError::IdentityExhausted)?;
        let service =
            WaitBlock::new(queue, self.backing.words()).ok_or(SharedError::IdentityExhausted)?;
        self.backing = Backing::Waitable(service);
        Ok(self)
    }

    pub fn waiters(&self) -> Option<&'a WaitQueue<'a>> {
        self.backing.service().map(WaitBlock::queue)
    }

    /// An attached empty queue still occupies a header and has an identity.
    pub fn waiter_capacity(&self) -> Option<usize> {
        self.waiters().map(WaitQueue::capacity)
    }

    /// Charge each local binding for the complete block and optional queue,
    /// even if another object shares them. Computing the extent needs no grant.
    pub fn bytes<E>(shape: Buffer, waiter_capacity: Option<usize>) -> Result<usize, Fault<E>> {
        if !shape.is_shared() {
            return Err(Fault::InvalidState);
        }
        match Self::checked_extent(shape, waiter_capacity) {
            Some(bytes) => Ok(bytes),
            None => Err(Fault::Overflow),
        }
    }

    pub fn byte_length(&self) -> usize {
        self.length.load(Ordering::SeqCst)
    }

    pub const fn max_byte_length(&self) -> usize {
        self.initial.max_byte_length()
    }

    const fn word_count(shape: Buffer) -> usize {
        shape.max_byte_length().div_ceil(8)
    }

    // Keep intermediate size checks independent of the host error payload.
    fn checked_extent(shape: Buffer, waiter_capacity: Option<usize>) -> Option<usize> {
        let words = Self::word_count(shape).checked_mul(size_of::<AtomicU64>())?;
        let block = size_of::<Self>().checked_add(words)?;
        match waiter_capacity {
            Some(capacity) => block.checked_add(WaitQueue::bytes(capacity)?),
            None => Some(block),
        }
    }
}

/// A wait registration and ordinary access must use the same words.
/// Keep one slice even when the host supplies a wait service.
enum Backing<'a> {
    Plain(&'a [AtomicU64]),
    Waitable(WaitBlock<'a>),
}

impl<'a> Backing<'a> {
    const fn words(&self) -> &'a [AtomicU64] {
        match self {
            Self::Plain(words) => words,
            Self::Waitable(block) => block.words(),
        }
    }

    const fn service(&self) -> Option<&WaitBlock<'a>> {
        match self {
            Self::Plain(_) => None,
            Self::Waitable(block) => Some(block),
        }
    }
}

/// Resolve this grant through the host on every access. Only the block
/// and waiter service charged at binding may satisfy the grant.
pub struct Grant {
    key: SharedId,
    identity: Identity,
    bytes: usize,
}

impl Grant {
    pub fn bind<E>(
        key: SharedId,
        memory: &SharedMemory<'_>,
        shape: Buffer,
    ) -> Result<(Self, usize), BindError<E>> {
        if !shape.is_shared() {
            return Err(BindError::WrongKind);
        }
        if shape.is_fixed_length() != memory.initial.is_fixed_length()
            || shape.max_byte_length() != memory.max_byte_length()
            || shape.byte_length() > memory.byte_length()
        {
            return Err(BindError::Incompatible);
        }
        let bytes = match SharedMemory::bytes::<Infallible>(shape, memory.waiter_capacity()) {
            Ok(bytes) => bytes,
            Err(error) => return Err(BindError::Fault(error.widen())),
        };
        let grant = Self {
            key,
            identity: memory.identity,
            bytes,
        };
        Ok((grant, bytes))
    }

    pub const fn key(&self) -> SharedId {
        self.key
    }

    /// Releasing a dead block must work even after revocation.
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn resolve<'h, E>(
        &self,
        memory: Option<&'h SharedMemory<'_>>,
    ) -> Result<Block<'h>, Fault<E>> {
        let Some(memory) = memory else {
            return Err(Fault::MissingCapability(Capability::SharedMemory));
        };
        if memory.identity != self.identity {
            return Err(Fault::MissingCapability(Capability::SharedMemory));
        }
        Ok(Block(memory))
    }
}

/// A fresh grant check covers only this access. Take another witness after
/// suspension. Once granted, the physical block is fixed and can only grow.
#[derive(Clone, Copy)]
pub struct Block<'h>(&'h SharedMemory<'h>);

impl<'h> Block<'h> {
    pub const fn memory(self) -> &'h SharedMemory<'h> {
        self.0
    }

    pub fn waitable<E>(self, range: Range<usize>) -> Result<Place<'h>, Fault<E>> {
        if range.end > self.0.byte_length() {
            return Err(Fault::InvalidState);
        }
        self.0
            .backing
            .service()
            .ok_or(Fault::MissingCapability(Capability::AtomicWait))?
            .at(range)
            .ok_or(Fault::InvalidState)
    }

    pub fn same(self, other: Self) -> bool {
        ptr::eq(self.0, other.0)
    }

    pub fn shape<E>(self) -> Result<Buffer, Fault<E>> {
        let initial = self.0.initial;
        if initial.is_fixed_length() {
            return Ok(initial);
        }
        initial
            .grown(self.0.byte_length())
            .map_err(|_| Fault::InvalidState)
    }

    /// `SharedArrayBuffer.prototype.grow`. A racing larger growth changes
    /// the result to `RangeError`. Equal competing requests both succeed.
    /// On contention the caller must pay for a fresh attempt.
    pub fn try_grow<E>(self, next: Buffer) -> Result<Option<Resized>, Fault<E>> {
        let requested = next.byte_length();
        if self.0.initial.grown(requested) != Ok(next) {
            return Err(Fault::InvalidState);
        }
        let previous = self.0.byte_length();
        if requested < previous {
            return Ok(Some(Resized::Outgrown));
        }
        if requested == previous {
            return Ok(Some(Resized::Complete));
        }
        let updated =
            self.0
                .length
                .compare_exchange(previous, requested, Ordering::SeqCst, Ordering::SeqCst);
        Ok(updated.is_ok().then_some(Resized::Complete))
    }

    /// An aligned, non-tearing integer access. `DataView` uses read/write.
    pub fn lane<E>(self, range: Range<usize>) -> Result<Lane<'h>, Fault<E>> {
        let size = range.len();
        if !matches!(size, 1 | 2 | 4 | 8)
            || !range.start.is_multiple_of(size)
            || range.end > self.0.byte_length()
        {
            return Err(Fault::InvalidState);
        }
        Lane::at(self.0.backing.words(), range).ok_or(Fault::Capacity)
    }

    pub fn read<E>(self, range: Range<usize>, out: &mut [u8]) -> Result<(), Fault<E>> {
        let (first, second, count) = self.split(range, out.len())?;
        let (low, high) = out.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
        if let Some(lane) = first {
            load(lane, low);
        }
        if let Some(lane) = second {
            load(lane, high);
        }
        Ok(())
    }

    /// A misaligned `DataView` access may span two words and tear. Validate
    /// both destinations first. Each successful word update is irrevocable.
    pub fn write(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        range: Range<usize>,
        bytes: &[u8],
    ) -> Result<(), Fault<Infallible>> {
        let (first, second, count) = self.split(range, bytes.len())?;
        let (low, high) = bytes.split_at_checked(count).ok_or(Fault::Capacity)?;
        if let Some(lane) = first {
            lane.store(cancel, budget, bits(low)).map_err(Stop::fault)?;
        }
        if let Some(lane) = second {
            lane.store(cancel, budget, bits(high))
                .map_err(Stop::fault)?;
        }
        Ok(())
    }

    fn split<E>(
        self,
        range: Range<usize>,
        size: usize,
    ) -> Result<(Option<Lane<'h>>, Option<Lane<'h>>, usize), Fault<E>> {
        if size > 8
            || range.end.checked_sub(range.start) != Some(size)
            || range.end > self.0.byte_length()
        {
            return Err(Fault::InvalidState);
        }
        if size == 0 {
            return Ok((None, None, 0));
        }
        let boundary = (range.start | 7).checked_add(1).ok_or(Fault::Overflow)?;
        let mid = boundary.min(range.end);
        let count = mid.checked_sub(range.start).ok_or(Fault::Overflow)?;
        let first = Lane::at(self.0.backing.words(), range.start..mid).ok_or(Fault::Capacity)?;
        let second = if mid < range.end {
            Some(Lane::at(self.0.backing.words(), mid..range.end).ok_or(Fault::Capacity)?)
        } else {
            None
        };
        Ok((Some(first), second, count))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resized {
    Complete,
    Outgrown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedError {
    InvalidLength,
    Capacity,
    IdentityExhausted,
}

impl fmt::Display for SharedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidLength => "invalid shared memory length",
            Self::Capacity => "incorrect shared memory capacity",
            Self::IdentityExhausted => "shared block identities exhausted",
        })
    }
}

impl Error for SharedError {}

pub type BindError<E> = BindingError<Fault<E>>;

fn load(lane: Lane<'_>, out: &mut [u8]) {
    for (byte, value) in out.iter_mut().zip(lane.load().to_le_bytes()) {
        *byte = value;
    }
}

fn bits(bytes: &[u8]) -> u64 {
    let mut value = [0; 8];
    for (slot, byte) in value.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    u64::from_le_bytes(value)
}
