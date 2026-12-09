//! Canonical realm-local integer identities. Index zero is always 0n.
#![no_std]

use core::cmp::Ordering;
use core::future::Future;
use core::iter;
use core::mem::size_of_val;
use core::pin::pin;

use jillclimb_bigint::{BigInt, Error, Work};
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::BigIntId;

/// Maximum total number of retained limbs addressable by packed end offsets.
const MAX_LIMBS: usize = 0x7fff_ffff;

/// Storage for signed integer tables and temporary arithmetic limbs.
pub trait BigIntHost: Host {
    type BigIntBuffer: AsRef<[u32]> + AsMut<[u32]> + Send + Sync;

    fn bigint_buffer(
        &self,
        words: usize,
    ) -> impl Future<Output = Result<Self::BigIntBuffer, Self::Error>> + Send;
}

/// An append-only table. Each nonzero integer has one packed end offset
/// followed, after the offset table, by its little-endian magnitude. A
/// single allocation owns both parts. Offsets address at most 2³¹−1 limbs.
pub struct BigInts<H: BigIntHost> {
    words: Option<H::BigIntBuffer>,
    last: u32,
    used: usize,
}

impl<H: BigIntHost> BigInts<H> {
    pub const fn new() -> Self {
        Self {
            words: None,
            last: 0,
            used: 0,
        }
    }

    pub const fn contains(&self, id: BigIntId) -> bool {
        id.index() <= self.last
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
        let existing = if value.limbs().is_empty() {
            Some(BigIntId::new(0))
        } else {
            self.find(self.last, value, &mut Fuel::new(host, budget))
                .await?
        };
        if let Some(id) = existing {
            return Ok(Prepared {
                host,
                table: self,
                id,
                replacement: None,
                guard: budget.reserve(host, Resource::MemoryBytes, 0)?,
            });
        }

        let last = self.last.checked_add(1).ok_or(Fault::Overflow)?;
        let used = self
            .used
            .checked_add(value.limbs().len())
            .ok_or(Fault::Overflow)?;
        let word = encode(used, value.negative())?;
        let size = usize::try_from(last)
            .map_err(|_| Fault::Overflow)?
            .checked_add(used)
            .ok_or(Fault::Overflow)?;
        let (mut replacement, mut guard) =
            pin!(budget.storage(host, size, || host.bigint_buffer(size))).await?;
        let View { ends, limbs } = self.view()?;
        let old_bytes = size_of_val(ends)
            .checked_add(size_of_val(limbs))
            .ok_or(Fault::Overflow)?;
        let mut target = writable(&mut replacement, size)?.iter_mut();
        for source in ends
            .iter()
            .chain(iter::once(&word))
            .chain(limbs)
            .chain(value.limbs())
        {
            guard.charge_fuel(host, 1).await?;
            *target.next().ok_or(Fault::Capacity)? = *source;
        }
        if replacement.as_ref().len() != size {
            return Err(Fault::Capacity);
        }
        guard.check(host)?;
        Ok(Prepared {
            host,
            table: self,
            id: BigIntId::new(last),
            replacement: Some(Replacement {
                old_bytes,
                words: replacement,
                used,
            }),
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
        out.u32(self.last)?;
        out.size(self.used)?;
        for index in 1..=self.last {
            let value = self.get(BigIntId::new(index))?;
            out.flag(value.negative())?;
            out.size(value.limbs().len())?;
            for &word in value.limbs() {
                out.u32(word)?;
            }
        }
        Ok(())
    }

    /// Restore into one isolated reservation. Validate lengths, canonical
    /// magnitudes and uniqueness before publishing IDs for cross-references.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let last = input.u32()?;
        let count = usize::try_from(last).map_err(|_| SnapshotError::Invalid)?;
        let used = input.size()?;
        if used < count || used > MAX_LIMBS || (count == 0 && used != 0) {
            return Err(SnapshotError::Invalid);
        }
        if count == 0 {
            return Ok(Self::new());
        }
        let descriptors = count.checked_mul(9).ok_or(Fault::Overflow)?;
        let payload = used.checked_mul(4).ok_or(Fault::Overflow)?;
        input.require_remaining(descriptors.checked_add(payload).ok_or(Fault::Overflow)?)?;
        let size = count.checked_add(used).ok_or(Fault::Overflow)?;
        input.require_memory(
            budget,
            size.checked_mul(size_of::<u32>()).ok_or(Fault::Overflow)?,
        )?;
        let (mut buffer, mut guard) = budget
            .storage(host, size, || host.bigint_buffer(size))
            .await?;
        let (ends, mut remaining) = writable(&mut buffer, size)?
            .split_at_mut_checked(count)
            .ok_or(Fault::Capacity)?;
        for end in ends {
            let negative = input.flag()?;
            let len = input.size()?;
            if len == 0 {
                return Err(SnapshotError::Invalid);
            }
            let (words, tail) = remaining
                .split_at_mut_checked(len)
                .ok_or(SnapshotError::Invalid)?;
            for word in &mut *words {
                *word = input.u32()?;
            }
            BigInt::new(negative, words).ok_or(SnapshotError::Invalid)?;
            *end = encode(
                used.checked_sub(tail.len()).ok_or(Fault::Capacity)?,
                negative,
            )?;
            remaining = tail;
        }
        if !remaining.is_empty() {
            return Err(SnapshotError::Invalid);
        }
        let store = Self {
            words: Some(buffer),
            last,
            used,
        };
        // A single entry has no deduplication reads. Check its storage too.
        store.view()?;
        for index in 2..=last {
            let value = store.get(BigIntId::new(index))?;
            if store
                .find(index.saturating_sub(1), value, &mut || input.check())
                .await?
                .is_some()
            {
                return Err(SnapshotError::Invalid);
            }
        }
        guard.check(host)?;
        guard.keep();
        Ok(store)
    }

    async fn find<E>(
        &self,
        last: u32,
        value: BigInt<'_>,
        tick: &mut impl Work<E>,
    ) -> Result<Option<BigIntId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        for index in 1..=last {
            let id = BigIntId::new(index);
            if self.get(id)?.compare(value, tick).await? == Ordering::Equal {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Borrow existing integers without granting storage or interning access.
    pub fn view(&self) -> Result<View<'_>, Fault<H::Error>> {
        let count = usize::try_from(self.last).map_err(|_| Fault::Overflow)?;
        let words: &[u32] = if let Some(buf) = &self.words {
            buf.as_ref()
        } else {
            &[]
        };
        let (ends, limbs) = words.split_at_checked(count).ok_or(Fault::Capacity)?;
        if limbs.len() != self.used {
            return Err(Fault::Capacity);
        }
        Ok(View { ends, limbs })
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
    replacement: Option<Replacement<H>>,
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
        if let Some(next) = self.replacement {
            if self.guard.storage_bytes() != Some(size_of_val(next.words.as_ref())) {
                return Err(Fault::Capacity);
            }
            // Protect both charges before the irreversible write. Drop the
            // old reservation only on success, the new one only on failure.
            let mut old = self.guard.reserve(self.host, Resource::MemoryBytes, 0)?;
            old.reclaim_storage(next.old_bytes)?;
            if !publish() {
                old.keep();
                return Ok(None);
            }
            // The old backing remains charged through its destructor.
            self.table.words = Some(next.words);
            self.table.last = self.id.index();
            self.table.used = next.used;
            drop(old);
            self.guard.keep();
        } else {
            // Staging a dependent result can change the host's view of a
            // previously valid entry. Zero needs no backing.
            self.table.get(self.id)?;
            self.guard.check(self.host)?;
            if !publish() {
                return Ok(None);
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

struct Replacement<H: BigIntHost> {
    old_bytes: usize,
    words: H::BigIntBuffer,
    used: usize,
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
        if !self
            .budget
            .try_fuel(self.host)
            .map_err(jillclimb_policy::Stop::fault)?
        {
            self.budget.charge_fuel(self.host, 1).await?;
        }
        Ok(())
    }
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
