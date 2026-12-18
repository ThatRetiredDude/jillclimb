//! Canonical realm-local integer identities. Index zero is always 0n.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;
use core::future::Future;
use core::mem::{size_of, size_of_val};
use core::pin::pin;
use core::ptr;

use jillclimb_bigint::{BigInt, Error, Work};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_policy::{Budget, Fault, Host, Limit, Reservation, Resource, Stop};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::BigIntId;

/// Maximum total number of retained limbs addressable by packed end offsets.
const MAX_LIMBS: usize = 0x7fff_ffff;

// Each nonzero ID owns at least one limb, so the count never needs bit 31.
// Compact snapshots use the original untagged count. This tag identifies
// the indexed layout; neither spare words nor hash buckets are serialized.
const INDEXED: u32 = 1 << 31;

// A power-of-two bucket array is the leaf level of a complete binary
// tree. IDs occupy at most 31 bits, so each internal node can borrow the
// high bit of one bucket until the index is complete.
const FULL: u32 = 1 << 31;

/// Storage for signed integer tables and temporary arithmetic limbs.
pub trait BigIntHost: Host {
    /// Addressable 32-bit limbs in a single arithmetic result. Exceeding
    /// this width throws a guest range error. Storage credit and aggregate
    /// table capacity are independent and remain under budget control.
    const MAX_RESULT_LIMBS: usize = MAX_LIMBS;

    type BigIntBuffer: AsRef<[u32]> + AsMut<[u32]> + Send + Sync;

    fn bigint_buffer(
        &self,
        words: usize,
    ) -> impl Future<Output = Result<Self::BigIntBuffer, Self::Error>> + Send;
}

/// An append-only table. Each nonzero integer has one packed end offset
/// followed, after the offset table, by its little-endian magnitude. A
/// single allocation owns both parts and any lookup index. Offsets address
/// at most 2³¹−1 limbs.
pub struct BigInts<H: BigIntHost> {
    words: Option<Stored<H::BigIntBuffer>>,
    last: u32,
    used: usize,
    indexed: bool,
    spare: usize,
}

impl<H: BigIntHost> BigInts<H> {
    pub const fn new() -> Self {
        Self {
            words: None,
            last: 0,
            used: 0,
            indexed: false,
            spare: 0,
        }
    }

    /// Include large magnitudes when estimating collection pressure.
    pub fn gc_weight(&self) -> usize {
        usize::try_from(self.last)
            .unwrap_or(usize::MAX)
            .saturating_add(self.used >> 5)
    }

    pub fn gc_len(&self) -> GcResult<usize> {
        usize::try_from(self.last)
            .map_err(|_| Fault::Overflow)?
            .checked_add(1)
            .ok_or(Fault::Overflow)
    }

    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult {
        // Check the host's storage witness before any store starts moving.
        if let Some(words) = &mut self.words {
            let size = Layout::new(self.last, self.used, self.indexed)?
                .size
                .checked_add(self.spare)
                .ok_or(Fault::Overflow)?;
            if words.read()?.len() != size {
                return Err(Fault::Capacity);
            }
            words.write(size)?;
        }
        gc.index(Space::BigInt, 0)?;
        Ok(())
    }

    /// Move limbs into the live prefix without allocating a second store.
    /// Keep the full reservation until the host replaces the backing buffer.
    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        let Some(stored) = &mut self.words else {
            return Ok(());
        };
        let old = Layout::new(self.last, self.used, self.indexed)?;
        let capacity = old.size.checked_add(self.spare).ok_or(Fault::Overflow)?;
        let words = stored.write(capacity)?;
        if gc.mapped(Space::BigInt, self.last)? == Some(self.last) {
            return Ok(());
        }
        let mut previous = old.start;
        let mut dest = 0usize;
        let mut used = 0usize;
        for (id, pos) in (1..=self.last).zip(0..old.count) {
            gc.check()?;
            let word = *words.get(pos).ok_or(Fault::Capacity)?;
            let end = old
                .start
                .checked_add(offset(word)?)
                .ok_or(Fault::Overflow)?;
            if gc.mapped(Space::BigInt, id)?.is_some() {
                // Compact each region separately. Moving limbs into the old
                // offset table now would overwrite unread descriptors.
                for src in previous..end {
                    gc.check()?;
                    let target = old.start.checked_add(used).ok_or(Fault::Overflow)?;
                    *words.get_mut(target).ok_or(Fault::Capacity)? =
                        *words.get(src).ok_or(Fault::Capacity)?;
                    used = used.checked_add(1).ok_or(Fault::Overflow)?;
                }
                *words.get_mut(dest).ok_or(Fault::Capacity)? = encode(used, word & 1 != 0)?;
                dest = dest.checked_add(1).ok_or(Fault::Overflow)?;
            }
            previous = end;
        }
        let count = u32::try_from(dest).map_err(|_| Fault::Overflow)?;
        if count == 0 {
            let bytes = size_of_val(words);
            *self = Self::new();
            return budget.release(Resource::MemoryBytes, bytes);
        }
        let next = Layout::new(count, used, self.indexed && count > u32::BITS)?;
        let spare = capacity.checked_sub(next.size).ok_or(Fault::Capacity)?;
        if next.start != old.start {
            for i in 0..used {
                gc.check()?;
                let source = old.start.checked_add(i).ok_or(Fault::Overflow)?;
                let target = next.start.checked_add(i).ok_or(Fault::Overflow)?;
                *words.get_mut(target).ok_or(Fault::Capacity)? =
                    *words.get(source).ok_or(Fault::Capacity)?;
            }
        }
        if next.indexed {
            // A synchronous Work callback never suspends. Reuse the same
            // bucket construction as insertion and snapshot import.
            let parts = next.split(words.get_mut(..next.size).ok_or(Fault::Capacity)?)?;
            let mut work = || gc.check();
            let view = View {
                ends: parts.ends,
                limbs: parts.limbs,
            };
            let mut index = pin!(view.rebuild(parts.slots, &mut work));
            let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
            match index.as_mut().poll(&mut cx) {
                core::task::Poll::Ready(Ok(true)) => {}
                core::task::Poll::Ready(Err(error)) => return Err(error),
                core::task::Poll::Ready(Ok(false)) | core::task::Poll::Pending => {
                    return Err(Fault::InvalidState);
                }
            }
        }
        self.last = count;
        self.used = used;
        self.indexed = next.indexed;
        self.spare = spare;
        Ok(())
    }

    pub const fn contains(&self, id: BigIntId) -> bool {
        id.index() <= self.last
    }

    /// A host can narrow the arithmetic width of the packed representation.
    pub const fn fits_result(limbs: usize) -> bool {
        limbs <= MAX_LIMBS && limbs <= H::MAX_RESULT_LIMBS
    }

    /// Reject a necessarily unrepresentable result before reserving scratch.
    /// Smaller results may reuse an existing ID even when the table is full.
    pub const fn check_size(&self, minimum: usize) -> Result<(), Fault<H::Error>> {
        if minimum > self.used && minimum > MAX_LIMBS.saturating_sub(self.used) {
            return Err(Fault::Overflow);
        }
        Ok(())
    }

    pub fn get(&self, id: BigIntId) -> Result<BigInt<'_>, Fault<H::Error>> {
        if id.index() == 0 {
            return Ok(BigInt::ZERO);
        }
        self.view()?.get(id)
    }

    /// The low 64 bits for typed-array and data-view writes.
    pub fn bits64(&self, id: BigIntId) -> Result<u64, Fault<H::Error>> {
        let value = self.get(id)?;
        let magnitude = match value.limbs() {
            [] => 0,
            [low] => u64::from(*low),
            [low, high, ..] => u64::from(*low) | (u64::from(*high) << 32),
        };
        Ok(if value.negative() {
            magnitude.wrapping_neg()
        } else {
            magnitude
        })
    }

    /// Interpret the 64 bits read from an unsigned or signed integer view.
    pub fn intern64(
        &mut self,
        host: &H,
        budget: &mut Budget,
        bits: u64,
        signed: bool,
    ) -> impl Future<Output = Result<BigIntId, Fault<H::Error>>> {
        self.intern64_with(host, budget, bits, signed, |_, id| Ok(id))
    }

    /// Stage a dependent result while the integer reservation is provisional.
    /// The callback cannot suspend. It must keep its own writes unpublished
    /// until this operation returns `Ok`, including when reusing an ID.
    pub async fn intern64_with<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        bits: u64,
        signed: bool,
        stage: impl FnOnce(&mut Budget, BigIntId) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        let prepared = pin!(self.prepare64(host, budget, bits, signed)).await?;
        prepared.finish(stage)
    }

    /// Stage the canonical result of a typed-array update without exposing
    /// an ID. A concurrent writer may still invalidate the sampled bits.
    pub async fn prepare64<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        bits: u64,
        signed: bool,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        let number = if signed {
            i128::from(bits.cast_signed())
        } else {
            i128::from(bits)
        };
        let mut limbs = [0; 4];
        let value = BigInt::from_i128(number, &mut limbs);
        pin!(self.prepare(host, budget, value)).await
    }

    /// Intern an exact epoch nanosecond count or other signed integer.
    pub async fn intern_i128(
        &mut self,
        host: &H,
        budget: &mut Budget,
        number: i128,
    ) -> Result<BigIntId, Fault<H::Error>> {
        let mut limbs = [0; 4];
        let value = BigInt::from_i128(number, &mut limbs);
        pin!(self.intern(host, budget, value)).await
    }

    /// Reserve a temporary output buffer. Only a completed, canonical
    /// result can become visible. Failures also release temporary storage.
    pub async fn create(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: usize,
        write: impl for<'a> FnOnce(
            &Self,
            &'a mut [u32],
            &mut Budget,
        ) -> Result<BigInt<'a>, Error<Fault<H::Error>>>,
    ) -> Result<BigIntId, Error<Fault<H::Error>>> {
        let (mut scratch, mut guard) = budget
            .storage(host, capacity, || host.bigint_buffer(capacity))
            .await
            .map_err(Error::Interrupted)?;
        let words = writable(&mut scratch, capacity).map_err(Error::Interrupted)?;
        let value = write(self, words, &mut guard)?;
        self.intern(host, &mut guard, value)
            .await
            .map_err(Error::Interrupted)
    }

    pub fn intern(
        &mut self,
        host: &H,
        budget: &mut Budget,
        value: BigInt<'_>,
    ) -> impl Future<Output = Result<BigIntId, Fault<H::Error>>> {
        self.intern_with(host, budget, value, |_, id| Ok(id))
    }

    /// Prepare a dependent result before publishing a canonical integer.
    /// As with [`Self::intern64_with`], the callback must not commit writes
    /// or expose the provisional identity until this operation succeeds.
    pub async fn intern_with<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        value: BigInt<'_>,
        stage: impl FnOnce(&mut Budget, BigIntId) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        let prepared = pin!(self.prepare(host, budget, value)).await?;
        prepared.finish(stage)
    }

    /// Stage a canonical value without publishing it. The resulting
    /// reservation does not borrow the input magnitude.
    pub async fn prepare<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        value: BigInt<'_>,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        budget.charge_fuel(host, 1).await?;
        let old = self.layout()?;
        let search = if value.limbs().is_empty() {
            Search::Found(BigIntId::new(0))
        } else {
            let (view, index) = self.parts(old)?;
            // Poll in place. Moving the nested search and reindex futures
            // adds their temporaries to every arithmetic caller's stack.
            pin!(view.find(index, value, &mut Fuel::new(host, budget))).await?
        };
        let slot = match search {
            Search::Found(id) => {
                return Ok(Prepared {
                    host,
                    table: self,
                    id,
                    pending: Pending::Existing,
                    guard: budget.reserve(host, Resource::MemoryBytes, 0)?,
                });
            }
            Search::Vacant(slot) => slot,
        };

        let last = self.last.checked_add(1).ok_or(Fault::Overflow)?;
        let used = self
            .used
            .checked_add(value.limbs().len())
            .ok_or(Fault::Overflow)?;
        let word = encode(used, value.negative())?;
        let mut next = Layout::new(last, used, last > u32::BITS)?;
        if self.indexed && self.spare == 0 && old.size == next.size {
            let buffer = self.words.as_mut().ok_or(Fault::InvalidState)?;
            let mut pending = next.split(buffer.write(next.size)?)?;
            pin!(pending.append(word, value, &mut Fuel::new(host, budget))).await?;
            return Ok(Prepared {
                host,
                table: self,
                id: BigIntId::new(last),
                pending: Pending::Append { used, slot },
                guard: budget.reserve(host, Resource::MemoryBytes, 0)?,
            });
        }
        // Prefer exact storage for small tables or if the peak reservation
        // cannot accommodate both the old backing and spare indexed capacity.
        if let Limit::Finite(max) = budget.policy().limit(Resource::MemoryBytes)
            && next.bytes()? > max.saturating_sub(budget.used(Resource::MemoryBytes))
        {
            next = Layout::new(last, used, false)?;
        }
        // The host initializes every word, including unused capacity.
        budget.charge_fuel(host, next.size).await?;
        let (mut replacement, mut guard) =
            pin!(budget.storage(host, next.size, || host.bigint_buffer(next.size))).await?;
        let (location, payload) = Location::bind(&mut replacement, next.size)?;
        let mut parts = next.split(payload)?;
        let (view, _) = self.parts(old)?;
        let mut tick = Fuel::new(host, &mut guard);
        for (dest, source) in parts
            .ends
            .iter_mut()
            .zip(view.ends)
            .chain(parts.limbs.iter_mut().zip(view.limbs))
        {
            tick.step().await?;
            *dest = *source;
        }
        pin!(parts.append(word, value, &mut tick)).await?;
        if next.indexed && !pin!(parts.index(&mut tick)).await? {
            return Err(Fault::InvalidState);
        }
        let replacement = Stored {
            buffer: replacement,
            location,
        };
        if replacement.read()?.len() != next.size {
            return Err(Fault::Capacity);
        }
        guard.check(host)?;
        let old_bytes = old.reserved(self.spare)?;
        Ok(Prepared {
            host,
            table: self,
            id: BigIntId::new(last),
            pending: Pending::Replace {
                old_bytes,
                words: replacement,
                used,
                indexed: next.indexed,
            },
            guard,
        })
    }

    /// Emit all nonzero integers in ID order, without exposing packed offsets.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        out.begin("bigints")?;
        let packed = if self.indexed {
            self.last | INDEXED
        } else {
            self.last
        };
        // An indexed store cannot be empty. Use that otherwise invalid
        // header to preserve a compacted store's excess reservation.
        if self.spare != 0 {
            out.named_u32("last_and_index_flag", INDEXED)?;
            out.named_size("spare", self.spare)?;
            out.named_u32("last_with_spare", packed)?;
        } else {
            out.named_u32("last_and_index_flag", packed)?;
        }
        out.named_size("used", self.used)?;
        for index in 1..=self.last {
            let value = self.get(BigIntId::new(index))?;
            out.begin("bigint")?;
            out.named_flag("negative", value.negative())?;
            out.named_size("limb_count", value.limbs().len())?;
            for &word in value.limbs() {
                out.named_u32("limb", word)?;
            }
            out.end()?;
        }
        out.end()
    }

    /// Validate lengths, canonical magnitudes and uniqueness before publishing
    /// IDs for cross-references. Large compact tables need one temporary word
    /// per entry since they have no buckets to lend to the uniqueness check.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("bigints")?;
        let mut packed = input.named_u32("last_and_index_flag")?;
        let spare = if packed == INDEXED && !input.legacy_gc() {
            let spare = input.named_size("spare")?;
            packed = input.named_u32("last_with_spare")?;
            if spare == 0 || packed & !INDEXED == 0 {
                return Err(SnapshotError::Invalid);
            }
            spare
        } else {
            0
        };
        let last = packed & !INDEXED;
        let indexed = packed & INDEXED != 0;
        let count = usize::try_from(last).map_err(|_| SnapshotError::Invalid)?;
        let used = input.named_size("used")?;
        if used < count
            || used > MAX_LIMBS
            || (count == 0 && used != 0)
            || (indexed && last <= u32::BITS)
        {
            return Err(SnapshotError::Invalid);
        }
        if count == 0 {
            input.end()?;
            return Ok(Self::new());
        }
        let descriptors = count.checked_mul(9).ok_or(Fault::Overflow)?;
        let payload = used.checked_mul(4).ok_or(Fault::Overflow)?;
        input.require_remaining(descriptors.checked_add(payload).ok_or(Fault::Overflow)?)?;
        let layout = Layout::new(last, used, indexed)?;
        let size = layout.size.checked_add(spare).ok_or(Fault::Overflow)?;
        input.require_memory(budget, layout.reserved(spare)?)?;
        let (mut buffer, mut guard) = budget
            .storage(host, size, || host.bigint_buffer(size))
            .await?;
        let (location, payload) = Location::bind(&mut buffer, size)?;
        let mut parts = layout.split(payload.get_mut(..layout.size).ok_or(Fault::Capacity)?)?;
        let mut remaining = &mut *parts.limbs;
        for end in &mut *parts.ends {
            input.begin("bigint")?;
            let negative = input.named_flag("negative")?;
            let len = input.named_size("limb_count")?;
            if len == 0 {
                return Err(SnapshotError::Invalid);
            }
            let (words, tail) = remaining
                .split_at_mut_checked(len)
                .ok_or(SnapshotError::Invalid)?;
            for word in &mut *words {
                *word = input.named_u32("limb")?;
            }
            input.end()?;
            BigInt::new(negative, words).ok_or(SnapshotError::Invalid)?;
            *end = encode(
                used.checked_sub(tail.len()).ok_or(Fault::Capacity)?,
                negative,
            )?;
            remaining = tail;
        }
        input.end()?;
        if !remaining.is_empty() {
            return Err(SnapshotError::Invalid);
        }
        let mut traversal = input.traversal();
        let mut tick = || traversal.check().map_err(Stop::fault);
        let unique = if last <= u32::BITS {
            // Small tables never grow an index and may have no spare credit.
            pin!(parts.index(&mut tick)).await
        } else {
            let view = View {
                ends: parts.ends,
                limbs: parts.limbs,
            };
            if indexed {
                pin!(view.rebuild(parts.slots, &mut tick)).await
            } else {
                let (scratch, _memory) =
                    pin!(guard.storage(host, count, || host.bigint_buffer(count))).await?;
                let mut scratch = scratch;
                view.unique(writable(&mut scratch, count)?, &mut tick)
            }
        }
        .map_err(Fault::widen)?;
        if !unique {
            return Err(SnapshotError::Invalid);
        }
        let store = Self {
            words: Some(Stored { buffer, location }),
            last,
            used,
            indexed,
            spare,
        };
        store.view()?;
        guard.check(host)?;
        guard.keep();
        Ok(store)
    }

    /// Borrow existing integers without granting storage or interning access.
    pub fn view(&self) -> Result<View<'_>, Fault<H::Error>> {
        let (view, _) = self.parts(self.layout()?)?;
        Ok(view)
    }

    fn layout(&self) -> Result<Layout, Fault<H::Error>> {
        Layout::new(self.last, self.used, self.indexed)
    }

    fn parts(&self, layout: Layout) -> Result<(View<'_>, &[u32]), Fault<H::Error>> {
        let words: &[u32] = if let Some(buf) = &self.words {
            buf.read()?
        } else {
            &[]
        };
        if Some(words.len()) != layout.size.checked_add(self.spare) {
            return Err(Fault::Capacity);
        }
        let ends = words.get(..layout.count).ok_or(Fault::Capacity)?;
        let limbs = words.get(layout.start..layout.end).ok_or(Fault::Capacity)?;
        let slots = words
            .get(layout.slots..layout.size)
            .ok_or(Fault::Capacity)?;
        Ok((View { ends, limbs }, slots))
    }
}

impl<H: BigIntHost> Default for BigInts<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// An exclusive, provisional integer reservation. Dropping it or losing a
/// compare-and-exchange releases the replacement and preserves existing IDs.
#[must_use]
pub struct Prepared<'a, H: BigIntHost> {
    host: &'a H,
    table: &'a mut BigInts<H>,
    id: BigIntId,
    pending: Pending<H>,
    guard: Reservation<'a>,
}

impl<H: BigIntHost> Prepared<'_, H> {
    /// Commit an unconditional dependent write before releasing any
    /// storage. No host callback runs between admission and publication.
    pub fn commit(self, publish: impl FnOnce()) -> Result<BigIntId, Fault<H::Error>> {
        let id = self.id;
        self.commit_if(|| {
            publish();
            true
        })?;
        Ok(id)
    }

    /// Run one infallible, synchronous publication after validating the
    /// charge transfer and cancellation. Return the ID only if it succeeds.
    /// The operation must leave its destination unchanged on `false`.
    pub fn commit_if(
        mut self,
        publish: impl FnOnce() -> bool,
    ) -> Result<Option<BigIntId>, Fault<H::Error>> {
        match self.pending {
            Pending::Replace {
                old_bytes,
                words,
                used,
                indexed,
            } => {
                self.table.view()?;
                if self.guard.storage_bytes() != Some(size_of_val(words.read()?)) {
                    return Err(Fault::Capacity);
                }
                // Protect both charges before the irreversible write. Drop the
                // old reservation only on success, the new one only on failure.
                let mut old = self.guard.reserve(self.host, Resource::MemoryBytes, 0)?;
                old.reclaim_storage(old_bytes)?;
                if !publish() {
                    old.keep();
                    return Ok(None);
                }
                // The old backing remains charged through its destructor.
                self.table.words = Some(words);
                self.table.last = self.id.index();
                self.table.used = used;
                self.table.indexed = indexed;
                self.table.spare = 0;
                drop(old);
                self.guard.keep();
            }
            Pending::Append { used, slot } => {
                let layout = Layout::new(self.id.index(), used, true)?;
                self.table.parts(layout)?.0.get(self.id)?;
                let words = self.table.words.as_mut().ok_or(Fault::InvalidState)?;
                let parts = layout.split(words.write(layout.size)?)?;
                let entry = parts.slots.get_mut(slot).ok_or(Fault::Capacity)?;
                if *entry != 0 {
                    return Err(Fault::InvalidState);
                }
                self.guard.check(self.host)?;
                if !publish() {
                    return Ok(None);
                }
                *entry = self.id.index();
                self.table.last = self.id.index();
                self.table.used = used;
            }
            Pending::Existing => {
                // Staging a dependent result can change the host's view of a
                // previously valid entry. Zero needs no backing.
                self.table.get(self.id)?;
                self.guard.check(self.host)?;
                if !publish() {
                    return Ok(None);
                }
            }
        }
        Ok(Some(self.id))
    }

    fn finish<T>(
        mut self,
        stage: impl FnOnce(&mut Budget, BigIntId) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        let result = stage(&mut self.guard, self.id)?;
        self.commit(|| {})?;
        Ok(result)
    }
}

enum Pending<H: BigIntHost> {
    Existing,
    Append {
        used: usize,
        slot: usize,
    },
    Replace {
        old_bytes: usize,
        words: Stored<H::BigIntBuffer>,
        used: usize,
        indexed: bool,
    },
}

/// The witness belongs to the buffer and never enters the snapshot stream.
struct Stored<B> {
    buffer: B,
    location: Location,
}

impl<B: AsRef<[u32]>> Stored<B> {
    fn read<E>(&self) -> Result<&[u32], Fault<E>> {
        let words = self.buffer.as_ref();
        if Location::of::<B>(ptr::from_ref(&self.buffer).addr(), words) != self.location {
            return Err(Fault::Capacity);
        }
        Ok(words)
    }
}

impl<B: AsMut<[u32]>> Stored<B> {
    fn write<E>(&mut self, count: usize) -> Result<&mut [u32], Fault<E>> {
        let (location, words) = Location::bind(&mut self.buffer, count)?;
        if location != self.location {
            return Err(Fault::Capacity);
        }
        Ok(words)
    }
}

/// Addresses are compared only. Each access uses the freshly borrowed
/// slice and checks its extent independently.
#[derive(PartialEq)]
enum Location {
    Inline(usize),
    External(usize),
}

impl Location {
    fn bind<B, E>(buffer: &mut B, count: usize) -> Result<(Self, &mut [u32]), Fault<E>>
    where
        B: AsMut<[u32]>,
    {
        let owner = ptr::from_ref(buffer).addr();
        let words = writable(buffer, count)?;
        Ok((Self::of::<B>(owner, words), words))
    }

    fn of<B>(owner: usize, words: &[u32]) -> Self {
        let start = words.as_ptr().addr();
        if let Some(offset) = start.checked_sub(owner)
            && offset < size_of::<B>()
        {
            return Self::Inline(offset);
        }
        Self::External(start)
    }
}

/// Read-only access to a realm's integer table. Each lookup checks its ID,
/// offsets and canonical magnitude before returning a borrowed integer.
pub struct View<'a> {
    ends: &'a [u32],
    limbs: &'a [u32],
}

impl<'a> View<'a> {
    pub fn get<E>(&self, id: BigIntId) -> Result<BigInt<'a>, Fault<E>> {
        if id.index() == 0 {
            return Ok(BigInt::ZERO);
        }
        let index = usize::try_from(id.index()).map_err(|_| Fault::Overflow)?;
        let (&last, prior) = self
            .ends
            .get(..index)
            .and_then(|entries| entries.split_last())
            .ok_or(Fault::InvalidState)?;
        let start = offset(prior.last().copied().unwrap_or(0))?;
        let end = offset(last)?;
        let magnitude = self.limbs.get(start..end).ok_or(Fault::InvalidState)?;
        if magnitude.is_empty() {
            return Err(Fault::InvalidState);
        }
        BigInt::new(last & 1 != 0, magnitude).ok_or(Fault::InvalidState)
    }

    async fn find<E>(
        &self,
        slots: &[u32],
        value: BigInt<'_>,
        tick: &mut impl Work<Fault<E>>,
    ) -> Result<Search, Fault<E>> {
        if slots.is_empty() {
            let last = u32::try_from(self.ends.len()).map_err(|_| Fault::Overflow)?;
            for index in 1..=last {
                let id = BigIntId::new(index);
                if pin!(self.get(id)?.compare(value, tick)).await? == Ordering::Equal {
                    return Ok(Search::Found(id));
                }
            }
            return Ok(Search::Vacant(0));
        }
        let mask = slots.len().saturating_sub(1);
        let mut slot = pin!(bucket(value, mask, tick)).await?;
        for _ in slots {
            tick.step().await?;
            let &index = slots.get(slot).ok_or(Fault::Capacity)?;
            if index == 0 {
                return Ok(Search::Vacant(slot));
            }
            let id = BigIntId::new(index);
            if pin!(self.get(id)?.compare(value, tick)).await? == Ordering::Equal {
                return Ok(Search::Found(id));
            }
            slot = slot.checked_add(1).ok_or(Fault::Overflow)? & mask;
        }
        Err(Fault::InvalidState)
    }

    /// Sort IDs, not values. Group by width first so O(k log k) comparisons
    /// in a group of k equally wide integers cost at most O(log k) passes
    /// over that group's limbs, even when every high word is identical.
    fn unique(
        &self,
        mut order: &mut [u32],
        tick: &mut impl FnMut() -> Result<(), Fault<Infallible>>,
    ) -> Result<bool, Fault<Infallible>> {
        for (i, id) in order.iter_mut().enumerate() {
            tick()?;
            *id = u32::try_from(i)
                .map_err(|_| Fault::Overflow)?
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
        }
        let value = |id| self.get::<Infallible>(BigIntId::new(id));
        let width = |id| value(id).map(|n| n.limbs().len());
        jillclimb_index_sort::sort(
            order,
            |id| Some(id),
            |a, b| {
                tick()?;
                Ok::<_, Fault<Infallible>>(width(a)?.cmp(&width(b)?))
            },
        )?;
        while let Some(&first) = order.first() {
            let len = width(first)?;
            let mut count = 0usize;
            for &id in order.iter() {
                tick()?;
                if width(id)? != len {
                    break;
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
            let (group, rest) = order.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
            let mut compare = |a, b| -> Result<_, Fault<Infallible>> {
                tick()?;
                let (a, b) = (value(a)?, value(b)?);
                let mut result = a.negative().cmp(&b.negative());
                if result == Ordering::Equal {
                    for (lhs, rhs) in a.limbs().iter().zip(b.limbs()).rev() {
                        tick()?;
                        result = lhs.cmp(rhs);
                        if result != Ordering::Equal {
                            break;
                        }
                    }
                }
                Ok(result)
            };
            jillclimb_index_sort::sort(group, |id| Some(id), &mut compare)?;
            for pair in group.windows(2) {
                let &[a, b] = pair else {
                    return Err(Fault::Capacity);
                };
                if compare(a, b)? == Ordering::Equal {
                    return Ok(false);
                }
            }
            order = rest;
        }
        Ok(true)
    }

    /// Borrow the buckets to rule out duplicates, then reinsert in ID order
    /// so subsequent live probes pay exactly the same fuel. Once uniqueness
    /// is known, we can skip occupied ranges instead of probing them again.
    async fn rebuild(
        &self,
        slots: &mut [u32],
        tick: &mut (impl FnMut() -> Result<(), Fault<Infallible>> + Send),
    ) -> Result<bool, Fault<Infallible>> {
        let order = slots.get_mut(..self.ends.len()).ok_or(Fault::Capacity)?;
        if !self.unique(order, tick)? {
            return Ok(false);
        }
        for slot in slots.iter_mut() {
            tick()?;
            *slot = 0;
        }
        let last = u32::try_from(self.ends.len()).map_err(|_| Fault::Overflow)?;
        let mask = slots.len().checked_sub(1).ok_or(Fault::Capacity)?;
        for index in 1..=last {
            let value = self.get(BigIntId::new(index))?;
            let home = pin!(bucket(value, mask, tick)).await?;
            place(slots, home, index, tick)?;
        }
        for slot in slots {
            tick()?;
            *slot &= !FULL;
        }
        Ok(true)
    }
}

enum Search {
    Found(BigIntId),
    Vacant(usize),
}

// Indexed arrays grow independently by powers of two. The layout follows
// from live counts alone, so restore can charge exactly the original capacity.
#[derive(Clone, Copy)]
struct Layout {
    count: usize,
    start: usize,
    end: usize,
    slots: usize,
    size: usize,
    indexed: bool,
}

impl Layout {
    fn new<E>(last: u32, used: usize, indexed: bool) -> Result<Self, Fault<E>> {
        let count = usize::try_from(last).map_err(|_| Fault::Overflow)?;
        let (start, capacity, buckets) = if indexed {
            let ids = count.checked_next_power_of_two().ok_or(Fault::Overflow)?;
            let limbs = used.checked_next_power_of_two().ok_or(Fault::Overflow)?;
            (ids, limbs, ids.checked_mul(2).ok_or(Fault::Overflow)?)
        } else {
            (count, used, 0)
        };
        let end = start.checked_add(used).ok_or(Fault::Overflow)?;
        let slots = start.checked_add(capacity).ok_or(Fault::Overflow)?;
        let size = slots.checked_add(buckets).ok_or(Fault::Overflow)?;
        Ok(Self {
            count,
            start,
            end,
            slots,
            size,
            indexed,
        })
    }

    fn bytes<E>(self) -> Result<usize, Fault<E>> {
        self.reserved(0)
    }

    fn reserved<E>(self, spare: usize) -> Result<usize, Fault<E>> {
        self.size
            .checked_add(spare)
            .ok_or(Fault::Overflow)?
            .checked_mul(size_of::<u32>())
            .ok_or(Fault::Overflow)
    }

    fn split<E>(self, words: &mut [u32]) -> Result<Parts<'_>, Fault<E>> {
        let (body, slots) = words
            .split_at_mut_checked(self.slots)
            .ok_or(Fault::Capacity)?;
        let (ends, limbs) = body
            .get_mut(..self.end)
            .ok_or(Fault::Capacity)?
            .split_at_mut_checked(self.start)
            .ok_or(Fault::Capacity)?;
        Ok(Parts {
            ends: ends.get_mut(..self.count).ok_or(Fault::Capacity)?,
            limbs,
            slots,
        })
    }
}

struct Parts<'a> {
    ends: &'a mut [u32],
    limbs: &'a mut [u32],
    slots: &'a mut [u32],
}

impl Parts<'_> {
    // Only touch spare words before commit. Their bucket stays empty until
    // the dependent write succeeds and the new ID is published.
    async fn append<E>(
        &mut self,
        end: u32,
        value: BigInt<'_>,
        tick: &mut impl Work<Fault<E>>,
    ) -> Result<(), Fault<E>> {
        tick.step().await?;
        *self.ends.last_mut().ok_or(Fault::Capacity)? = end;
        let first = self
            .limbs
            .len()
            .checked_sub(value.limbs().len())
            .ok_or(Fault::Capacity)?;
        for (dest, &source) in self
            .limbs
            .get_mut(first..)
            .ok_or(Fault::Capacity)?
            .iter_mut()
            .zip(value.limbs())
        {
            tick.step().await?;
            *dest = source;
        }
        Ok(())
    }

    async fn index<E>(&mut self, tick: &mut impl Work<Fault<E>>) -> Result<bool, Fault<E>> {
        for dest in self.slots.iter_mut() {
            tick.step().await?;
            *dest = 0;
        }
        let view = View {
            ends: self.ends,
            limbs: self.limbs,
        };
        for prior in 0..view.ends.len() {
            let index = u32::try_from(prior)
                .map_err(|_| Fault::Overflow)?
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let value = view.get(BigIntId::new(index))?;
            let previous = View {
                ends: view.ends.get(..prior).ok_or(Fault::Capacity)?,
                limbs: view.limbs,
            };
            let Search::Vacant(slot) = pin!(previous.find(self.slots, value, tick)).await? else {
                return Ok(false);
            };
            if !self.slots.is_empty() {
                *self.slots.get_mut(slot).ok_or(Fault::Capacity)? = index;
            }
        }
        Ok(true)
    }
}

/// One running operation's fuel meter. Each step can park before changing
/// a limb without replaying a partially completed calculation.
pub struct Fuel<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H> Fuel<'a, H> {
    pub const fn new(host: &'a H, budget: &'a mut Budget) -> Self {
        Self { host, budget }
    }
}

impl<H: Host> Work<Fault<H::Error>> for Fuel<'_, H> {
    async fn step(&mut self) -> Result<(), Fault<H::Error>> {
        if !self.budget.try_fuel(self.host).map_err(Stop::fault)? {
            self.budget.charge_fuel(self.host, 1).await?;
        }
        Ok(())
    }
}

// FNV multiplication modulo 2^32. Fold the high bits down for small tables.
async fn bucket<E>(
    value: BigInt<'_>,
    mask: usize,
    tick: &mut impl Work<Fault<E>>,
) -> Result<usize, Fault<E>> {
    let mut hash = 2_166_136_261_u32 ^ u32::from(value.negative());
    for &limb in value.limbs() {
        tick.step().await?;
        hash = (hash ^ limb).wrapping_mul(16_777_619);
    }
    Ok(usize::try_from(hash ^ (hash >> 16)).map_err(|_| Fault::Overflow)? & mask)
}

fn full(slots: &[u32], node: usize) -> Result<bool, Fault<Infallible>> {
    if let Some(leaf) = node.checked_sub(slots.len()) {
        Ok(*slots.get(leaf).ok_or(Fault::Capacity)? & !FULL != 0)
    } else {
        Ok(*slots.get(node).ok_or(Fault::Capacity)? & FULL != 0)
    }
}

fn place(
    slots: &mut [u32],
    home: usize,
    id: u32,
    tick: &mut impl FnMut() -> Result<(), Fault<Infallible>>,
) -> Result<(), Fault<Infallible>> {
    let mut node = slots.len().checked_add(home).ok_or(Fault::Overflow)?;
    // Climb past right children to the next sibling. Going past the
    // rightmost leaf wraps to the root, which is at most half full.
    while full(slots, node)? {
        tick()?;
        node = node
            .checked_shr(node.trailing_ones())
            .ok_or(Fault::Overflow)?;
        node = node.checked_add(1).ok_or(Fault::Overflow)?;
    }
    // Choose the first free leaf in that range.
    while node < slots.len() {
        tick()?;
        node = node.checked_mul(2).ok_or(Fault::Overflow)?;
        if full(slots, node)? {
            node = node.checked_add(1).ok_or(Fault::Overflow)?;
        }
    }
    let leaf = node.checked_sub(slots.len()).ok_or(Fault::Overflow)?;
    *slots.get_mut(leaf).ok_or(Fault::Capacity)? |= id;
    while node > 1 && full(slots, node ^ 1)? {
        tick()?;
        node >>= 1;
        *slots.get_mut(node).ok_or(Fault::Capacity)? |= FULL;
    }
    Ok(())
}

/// Check the slice being used even if admission saw the correct extent.
fn writable<B, E>(buffer: &mut B, count: usize) -> Result<&mut [u32], Fault<E>>
where
    B: AsMut<[u32]>,
{
    let words = buffer.as_mut();
    if words.len() != count {
        return Err(Fault::Capacity);
    }
    Ok(words)
}

fn encode<E>(end: usize, negative: bool) -> Result<u32, Fault<E>> {
    if end > MAX_LIMBS {
        return Err(Fault::Overflow);
    }
    let offset = u32::try_from(end).map_err(|_| Fault::Overflow)?;
    Ok((offset << 1) | u32::from(negative))
}

fn offset<E>(word: u32) -> Result<usize, Fault<E>> {
    usize::try_from(word >> 1).map_err(|_| Fault::Overflow)
}
