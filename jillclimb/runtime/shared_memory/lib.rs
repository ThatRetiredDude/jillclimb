//! A host-owned shared data block. An exclusive initial borrow fixes its
//! physical extent and prevents any non-atomic access through aliasing slices.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::ops::Range;
use core::ptr;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_shared_lane::Lane;
use jillclimb_shared_wait::{Place, WaitBlock, WaitQueue};
use jillclimb_typed_array::Buffer;

/// The host creates a block once, before distributing references to agents.
/// The host owns the storage. Each binding also charges its full size to the
/// receiving instance, including the header and all currently inactive bytes.
pub struct SharedMemory<'a> {
    initial: Buffer,
    length: AtomicUsize,
    words: &'a [AtomicU64],
    waiters: Option<WaitBlock<'a>>,
}

impl<'a> SharedMemory<'a> {
    /// Supply exactly ceil(maximum / 8) words, or ceil(length / 8) for a
    /// fixed block. Failed validation leaves the storage untouched.
    pub fn new(
        words: &'a mut [AtomicU64],
        length: usize,
        maximum: Option<usize>,
    ) -> Result<Self, SharedError> {
        let initial = Buffer::shared(length, maximum).map_err(|_| SharedError::InvalidLength)?;
        if words.len() != Self::word_count(initial) {
            return Err(SharedError::Capacity);
        }
        // Zero inactive bytes as well. Growth must never overwrite bytes
        // published by a competing agent, including a partial final word.
        for word in &mut *words {
            *word.get_mut() = 0;
        }
        Ok(Self {
            initial,
            length: AtomicUsize::new(length),
            words,
            waiters: None,
        })
    }

    /// Attach one waiter list service before distributing references.
    /// The block's queue and identity cannot change while it is shared.
    pub fn with_waiters(mut self, queue: &'a WaitQueue<'a>) -> Result<Self, SharedError> {
        self.waiters =
            Some(WaitBlock::new(queue, self.words).ok_or(SharedError::IdentityExhausted)?);
        Ok(self)
    }

    pub fn waiters(&self) -> Option<&'a WaitQueue<'a>> {
        self.waiters.as_ref().map(WaitBlock::queue)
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

/// An explicit host-local authority. Never store the key in guest data.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SharedId(u64);

impl SharedId {
    pub const fn new(key: u64) -> Self {
        Self(key)
    }

    pub const fn index(self) -> u64 {
        self.0
    }
}

/// Resolve this grant through the host on every access. The address is used
/// only for equality. It is never dereferenced or exposed to the guest.
pub struct Grant {
    key: SharedId,
    identity: usize,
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
            identity: ptr::from_ref(memory).addr(),
        };
        Ok((grant, bytes))
    }

    pub const fn key(&self) -> SharedId {
        self.key
    }

    pub fn resolve<'h, E>(
        &self,
        memory: Option<&'h SharedMemory<'_>>,
    ) -> Result<Block<'h>, Fault<E>> {
        let Some(memory) = memory else {
            return Err(Fault::MissingCapability(Capability::SharedMemory));
        };
        if ptr::from_ref(memory).addr() != self.identity {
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
            .waiters
            .as_ref()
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
    pub fn grow<H>(
        self,
        host: &H,
        budget: &mut Budget,
        next: Buffer,
    ) -> Result<Resized, Fault<H::Error>>
    where
        H: Host,
    {
        let requested = next.byte_length();
        if self.0.initial.grown(requested) != Ok(next) {
            return Err(Fault::InvalidState);
        }
        let mut previous = self.0.byte_length();
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            if requested < previous {
                return Ok(Resized::Outgrown);
            }
            if requested == previous {
                return Ok(Resized::Complete);
            }
            match self.0.length.compare_exchange(
                previous,
                requested,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(Resized::Complete),
                Err(actual) => previous = actual,
            }
        }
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
        Lane::at(self.0.words, range).ok_or(Fault::Capacity)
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
    pub fn write<H>(
        self,
        host: &H,
        budget: &mut Budget,
        range: Range<usize>,
        bytes: &[u8],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let (first, second, count) = self.split(range, bytes.len())?;
        let (low, high) = bytes.split_at_checked(count).ok_or(Fault::Capacity)?;
        if let Some(lane) = first {
            lane.store(host, budget, bits(low))?;
        }
        if let Some(lane) = second {
            lane.store(host, budget, bits(high))?;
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
        let first = Lane::at(self.0.words, range.start..mid).ok_or(Fault::Capacity)?;
        let second = if mid < range.end {
            Some(Lane::at(self.0.words, mid..range.end).ok_or(Fault::Capacity)?)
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

#[derive(Debug, Eq, PartialEq)]
pub enum BindError<E> {
    Busy,
    WrongKind,
    Incompatible,
    AlreadyBound,
    PendingWait,
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for BindError<E> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E: fmt::Display> fmt::Display for BindError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Busy => "realm is busy",
            Self::WrongKind => "expected a shared array buffer",
            Self::Incompatible => "incompatible shared memory shape",
            Self::AlreadyBound => "shared memory already bound",
            Self::PendingWait => "buffer has a pending atomic wait",
            Self::Fault(error) => return error.fmt(f),
        })
    }
}

impl<E: Error + 'static> Error for BindError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Fault(error) => Some(error),
            Self::Busy
            | Self::WrongKind
            | Self::Incompatible
            | Self::AlreadyBound
            | Self::PendingWait => None,
        }
    }
}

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
