//! Canonical realm-local integer identities. Index zero is always 0n.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;
use core::fmt;
use core::future::Future;
use core::mem::{size_of, size_of_val};
use core::num::NonZeroU32;
use core::pin::pin;
use core::ptr;

use jillclimb_bigint::{BigInt, Error, Work};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_policy::{Account, Budget, Fault, Host, Limit, Reservation, Resource, Stop, live};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{BigIntId, BigIntSpace, IntegerIssuer};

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

/// Temporary limbs cannot outlive their reservation. Each writable borrow
/// checks the actual host view against the admitted extent.
pub struct Scratch<'a, H: BigIntHost> {
    buffer: H::BigIntBuffer,
    memory: Reservation<'a>,
    host: &'a H,
}

impl<'a, H: BigIntHost> Scratch<'a, H> {
    pub async fn new(
        host: &'a H,
        budget: &'a mut Budget,
        count: usize,
    ) -> Result<Self, Fault<H::Error>> {
        let (buffer, memory) =
            pin!(budget.storage(host, count, || host.bigint_buffer(count))).await?;
        Ok(Self {
            buffer,
            memory,
            host,
        })
    }

    pub fn borrow(&mut self) -> Result<&mut [u32], Fault<H::Error>> {
        self.memory.check(self.host)?;
        let count = self
            .memory
            .storage_bytes()
            .checked_div(size_of::<u32>())
            .ok_or(Fault::Overflow)?;
        writable(
            &mut self.buffer,
            count,
            &mut Fuel::new(self.host, &mut self.memory),
        )
    }
}

/// An integer table, append-only between collections. Each nonzero integer has one packed end offset
/// followed, after the offset table, by its little-endian magnitude. A
/// single allocation owns both parts and any lookup index. Offsets address
/// at most 2³¹−1 limbs.
pub struct BigInts<H: BigIntHost> {
    issuer: &'static IntegerIssuer,
    words: Option<Stored<H::BigIntBuffer>>,
    owner: Option<BigIntSpace>,
}

/// A plan may name an ID that another table can also issue to this
/// payer. Hold the traced table until relocation and rejoin the exact
/// workspace before writing. Dropping this loan leaves all limbs intact.
#[must_use]
pub struct IntegerTrace<'a, H: BigIntHost> {
    table: &'a mut BigInts<H>,
    key: jillclimb_gc::TraceKey,
}

impl<H: BigIntHost> IntegerTrace<'_, H> {
    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        let destination = self.key.integer_destination(gc)?;
        self.table.gc_compact(gc, budget, destination)
    }
}

impl<H: BigIntHost> BigInts<H> {
    /// Keep this interpreter image resident until its last value retires.
    pub const fn new() -> Self {
        Self::with_issuer(IntegerIssuer::LOCAL)
    }

    /// A host reloading interpreter code can keep its issuer resident.
    /// Collection and retries continue to use this same issuer.
    pub const fn with_issuer(issuer: &'static IntegerIssuer) -> Self {
        Self {
            issuer,
            words: None,
            owner: None,
        }
    }

    const fn last(&self) -> u32 {
        match &self.words {
            Some(words) => words.layout.last.get(),
            None => 0,
        }
    }

    const fn used(&self) -> usize {
        match &self.words {
            Some(words) => words.layout.used,
            None => 0,
        }
    }

    /// Include large magnitudes when estimating collection pressure.
    pub fn gc_weight(&self) -> usize {
        usize::try_from(self.last())
            .unwrap_or(usize::MAX)
            .saturating_add(self.used() >> 5)
    }

    pub fn gc_len(&self) -> GcResult<usize> {
        usize::try_from(self.last())
            .map_err(|_| Fault::Overflow)?
            .checked_add(1)
            .ok_or(Fault::Overflow)
    }

    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult<IntegerTrace<'_, H>> {
        // Validate the full allocation before any store starts moving.
        if let Some(words) = &mut self.words {
            let read = words.read();
            gc.poll()?;
            read?;
            words.lend(|| gc.poll())?;
        }
        let key = gc.bind_integers(self.gc_len()?, self.owner)?;
        Ok(IntegerTrace { table: self, key })
    }

    /// Move limbs into the live prefix without allocating a second store.
    /// Keep the full reservation until the host replaces the backing buffer.
    fn gc_compact(
        &mut self,
        gc: &mut Gc<'_>,
        budget: &mut Budget,
        destination: Option<BigIntSpace>,
    ) -> GcResult {
        let mut rewrite = Compaction {
            storage: &mut self.words,
            budget,
            retiring: None,
        };
        let Some(stored) = rewrite.storage.as_mut() else {
            return Ok(());
        };
        stored.account.check(rewrite.budget)?;
        let old = stored.layout;
        let last = old.last.get();
        let words = stored.lend(|| rewrite.budget.poll(gc.cancellation()).map_err(Stop::fault))?;
        let Some(destination) = destination else {
            return Ok(());
        };
        // Detached callback operands name the original IDs. Even a partial
        // rewrite must invalidate those stamps before moving any limbs.
        self.owner = None;
        rewrite.retiring = Some(size_of_val(words));
        let mut previous = old.start;
        let mut dest = 0usize;
        let mut used = 0usize;
        for (id, pos) in (1..=last).zip(0..old.count()?) {
            gc.check_budget(rewrite.budget)?;
            let word = *words.get(pos).ok_or(Fault::Capacity)?;
            let end = old
                .start
                .checked_add(offset(word)?)
                .ok_or(Fault::Overflow)?;
            if gc.mapped(Space::BigInt, id)?.is_some() {
                // Compact each region separately. Moving limbs into the old
                // offset table now would overwrite unread descriptors.
                for src in previous..end {
                    gc.check_budget(rewrite.budget)?;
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
        let Some(count) = NonZeroU32::new(count) else {
            rewrite.retire()?;
            return rewrite.budget.poll(gc.cancellation()).map_err(Stop::fault);
        };
        let mut next = Layout::new(count, used, old.indexed() && count.get() > u32::BITS)?;
        if next.size > old.capacity {
            return Err(Fault::Capacity);
        }
        next.capacity = old.capacity;
        if next.start != old.start {
            for i in 0..used {
                gc.check_budget(rewrite.budget)?;
                let source = old.start.checked_add(i).ok_or(Fault::Overflow)?;
                let target = next.start.checked_add(i).ok_or(Fault::Overflow)?;
                *words.get_mut(target).ok_or(Fault::Capacity)? =
                    *words.get(source).ok_or(Fault::Capacity)?;
            }
        }
        if next.indexed() {
            // A synchronous Work callback never suspends. Reuse the same
            // bucket construction as insertion and snapshot import.
            let parts = next.split(words.get_mut(..next.size).ok_or(Fault::Capacity)?)?;
            let mut work = || gc.check_budget(rewrite.budget);
            let view = Slots {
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
        self.owner = Some(destination);
        stored.layout = next;
        rewrite.retiring = None;
        Ok(())
    }

    /// Enumerate a committed integer in the current numbering.
    pub fn id_at(&self, index: u32) -> Option<BigIntId> {
        if index == 0 {
            Some(BigIntId::ZERO)
        } else if index <= self.last() {
            Some(self.owner?.id(index))
        } else {
            None
        }
    }

    pub fn contains(&self, id: BigIntId) -> bool {
        self.id_at(id.index()) == Some(id)
    }

    /// A host can narrow the arithmetic width of the packed representation.
    pub const fn fits_result(limbs: usize) -> bool {
        limbs <= MAX_LIMBS && limbs <= H::MAX_RESULT_LIMBS
    }

    /// Reject a necessarily unrepresentable result before reserving scratch.
    /// Smaller results may reuse an existing ID even when the table is full.
    pub const fn check_size(&self, minimum: usize) -> Result<(), Fault<H::Error>> {
        if minimum > self.used() && minimum > MAX_LIMBS.saturating_sub(self.used()) {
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

    /// Resolve an operand for an operation funded by this budget.
    pub fn get_for(&self, budget: &Budget, id: BigIntId) -> Result<BigInt<'_>, Fault<H::Error>> {
        self.check_account(budget)?;
        self.get(id)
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
    pub async fn intern64(
        &mut self,
        host: &H,
        budget: &mut Budget,
        bits: u64,
        signed: bool,
    ) -> Result<BigIntId, Fault<H::Error>> {
        let prepared = pin!(self.prepare64(host, budget, bits, signed)).await?;
        prepared.commit(|| {})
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

    /// The retained allocation and its meter can move independently.
    /// Only the payer may reuse the backing or reclaim its charge.
    pub fn check_account(&self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        if let Some(words) = &self.words {
            words.account.check(budget)?;
        }
        Ok(())
    }

    /// A callback can grow this table or move it to another address. A
    /// different table can use the same payer and the same integer IDs.
    pub fn suspend<T>(&mut self, state: T) -> Result<PendingIntegers<T>, Fault<H::Error>> {
        Ok(PendingIntegers {
            owner: self.identity()?,
            state,
        })
    }

    /// A read-only operation can also call guest code before looking up
    /// its next integer. Preserve the issuer when lending that view.
    pub fn bound_view(&mut self) -> Result<BoundView<'_>, Fault<H::Error>> {
        Ok(BoundView {
            owner: self.identity()?,
            view: self.view()?,
        })
    }

    fn identity(&mut self) -> Result<BigIntSpace, Fault<H::Error>> {
        match self.owner {
            Some(identity) => Ok(identity),
            None => {
                let fresh = self.issuer.issue().ok_or(Fault::Overflow)?;
                self.owner = Some(fresh);
                Ok(fresh)
            }
        }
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
            Fuel<'_, H>,
        ) -> Result<BigInt<'a>, Error<Fault<H::Error>>>,
    ) -> Result<BigIntId, Error<Fault<H::Error>>> {
        self.check_account(budget).map_err(Error::Interrupted)?;
        let mut scratch = pin!(Scratch::new(host, budget, capacity))
            .await
            .map_err(Error::Interrupted)?;
        let mut payer = Fuel::new(scratch.host, &mut scratch.memory);
        let words =
            writable(&mut scratch.buffer, capacity, &mut payer).map_err(Error::Interrupted)?;
        let value = write(self, words, payer)?;
        let result = pin!(self.prepare(host, &mut scratch.memory, value))
            .await
            .map_err(Error::Interrupted)?;
        // The host destructor can cancel or invalidate the table. Keep the
        // scratch charge live and the ID provisional through that callback.
        result
            .release(scratch.buffer)
            .map_err(Error::Interrupted)?
            .commit(|| {})
            .map_err(Error::Interrupted)
    }

    pub async fn intern(
        &mut self,
        host: &H,
        budget: &mut Budget,
        value: BigInt<'_>,
    ) -> Result<BigIntId, Fault<H::Error>> {
        let prepared = pin!(self.prepare(host, budget, value)).await?;
        prepared.commit(|| {})
    }

    /// Resolve a realm-local index without interning its magnitude again.
    /// The table and its payer stay borrowed until publication or discard.
    pub fn existing<'a>(
        &'a self,
        host: &'a H,
        budget: &'a mut Budget,
        id: BigIntId,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        self.check_account(budget)?;
        if !self.contains(id) {
            return Err(Fault::InvalidState);
        }
        Ok(Prepared {
            id,
            host,
            pending: Pending::Existing { table: self },
            guard: budget.reserve(host, live::MemoryBytes, 0)?,
        })
    }

    /// Stage a canonical value without publishing it. The resulting
    /// reservation does not borrow the input magnitude.
    pub async fn prepare<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        value: BigInt<'_>,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        self.check_account(budget)?;
        budget.charge_fuel(host, 1).await?;
        let search = if value.limbs().is_empty() {
            Search::Found(0)
        } else {
            let (view, index) = Fuel::new(host, budget).inspect(self.parts())?;
            // Poll in place. Moving the nested search and reindex futures
            // adds their temporaries to every arithmetic caller's stack.
            pin!(view.find(index, value, &mut Fuel::new(host, budget)))
                .await
                .map_err(Fault::widen)?
        };
        match search {
            Search::Found(index) => {
                self.existing(host, budget, self.id_at(index).ok_or(Fault::InvalidState)?)
            }
            Search::Vacant(vacant) => pin!(self.insert(host, budget, vacant)).await,
        }
    }

    /// Do not keep the replacement poll frame on the native stack while
    /// comparing existing entries. A vacancy carries the probed magnitude.
    async fn insert<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        vacant: Vacant<'_>,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        let Vacant { value, slot } = vacant;
        let last = match &self.words {
            Some(words) => words.layout.last.checked_add(1).ok_or(Fault::Overflow)?,
            None => NonZeroU32::MIN,
        };
        let used = self
            .used()
            .checked_add(value.limbs().len())
            .ok_or(Fault::Overflow)?;
        let id = self.identity()?.id(last.get());
        let word = encode(used, value.negative())?;
        let mut next = Layout::new(last, used, last.get() > u32::BITS)?;
        // Decide before splitting the exclusive borrow. Append owns the
        // existing backing, while replacement owns the whole destination.
        let can_append = self.words.as_ref().is_some_and(|buffer| {
            buffer.layout.indexed()
                && buffer.layout.size == next.size
                && buffer.layout.capacity == next.size
        });
        let table = match (can_append, self) {
            (
                true,
                Self {
                    words: Some(buffer),
                    ..
                },
            ) => {
                let mut pending = next.split(buffer.write(&mut Fuel::new(host, budget))?)?;
                pin!(pending.append(word, value, &mut Fuel::new(host, budget)))
                    .await
                    .map_err(Fault::widen)?;
                return Ok(Prepared {
                    id,
                    host,
                    pending: Pending::Append { buffer, next, slot },
                    guard: budget.reserve(host, live::MemoryBytes, 0)?,
                });
            }
            (_, table) => table,
        };
        // Prefer exact storage for small tables or if the peak reservation
        // cannot accommodate both the old backing and spare indexed capacity.
        if let Limit::Finite(max) = budget.policy().limit(Resource::MemoryBytes)
            && next.bytes()? > max.saturating_sub(budget.used(Resource::MemoryBytes))
        {
            next = Layout::new(last, used, false)?;
        }
        // The host initializes every word, including unused capacity.
        budget.charge_fuel(host, next.size).await?;
        let (replacement, mut guard) =
            pin!(budget.storage(host, next.size, || host.bigint_buffer(next.size))).await?;
        let replacement =
            pin!(table.rebuild(host, &mut guard, replacement, next, word, value)).await?;
        Ok(Prepared {
            id,
            host,
            pending: Pending::Replace {
                table,
                words: replacement,
            },
            guard,
        })
    }

    // Only the replacement needs a fresh index. Keep its copy and rehash
    // state off the native stack while polling the storage provider.
    async fn rebuild(
        &self,
        host: &H,
        guard: &mut Reservation<'_>,
        mut replacement: H::BigIntBuffer,
        next: Layout,
        word: u32,
        value: BigInt<'_>,
    ) -> Result<Stored<H::BigIntBuffer>, Fault<H::Error>> {
        let mut tick = Fuel::new(host, guard);
        let (location, payload) = Location::bind(&mut replacement, next.size, &mut tick)?;
        let mut parts = next.split(payload)?;
        let (view, _) = tick.inspect(self.parts())?;
        for (dest, source) in parts
            .ends
            .iter_mut()
            .zip(view.ends)
            .chain(parts.limbs.iter_mut().zip(view.limbs))
        {
            tick.step().await?;
            *dest = *source;
        }
        pin!(parts.append(word, value, &mut tick))
            .await
            .map_err(Fault::widen)?;
        if next.indexed() && !pin!(parts.index(&mut tick)).await.map_err(Fault::widen)? {
            return Err(Fault::InvalidState);
        }
        let replacement = Stored {
            buffer: replacement,
            account: guard.account().ok_or(Fault::Overflow)?,
            location,
            layout: next,
        };
        Fuel::new(host, guard).inspect(replacement.read())?;
        Ok(replacement)
    }

    /// Emit all nonzero integers in ID order, without exposing packed offsets.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        self.check_account(out.budget())?;
        out.bind_integers(self.owner)?;
        out.begin("bigints")?;
        let last = self.last();
        let packed = match &self.words {
            Some(words) if words.layout.indexed() => last | INDEXED,
            Some(_) | None => last,
        };
        // The otherwise invalid indexed-empty header records excess
        // allocation retained through in-place compaction.
        if let Some(words) = &self.words
            && words.layout.capacity != words.layout.size
        {
            let spare = words
                .layout
                .capacity
                .checked_sub(words.layout.size)
                .ok_or(Fault::Overflow)?;
            out.named_u32("last_and_index_flag", INDEXED)?;
            out.named_size("spare", spare)?;
            out.named_u32("last_with_spare", packed)?;
        } else {
            out.named_u32("last_and_index_flag", packed)?;
        }
        out.named_size("used", self.used())?;
        let (view, _) = self.parts()?;
        for index in 1..=last {
            let value = view.get(index)?;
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
    /// The decoder supplies a fresh numbering. Its issuing image must stay
    /// resident until the restored table and its values have retired.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let owner = input.claim_integers()?;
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
        let Some(last) = NonZeroU32::new(last) else {
            input.end()?;
            return Ok(Self::new());
        };
        let descriptors = count.checked_mul(9).ok_or(Fault::Overflow)?;
        let payload = used.checked_mul(4).ok_or(Fault::Overflow)?;
        input.require_remaining(descriptors.checked_add(payload).ok_or(Fault::Overflow)?)?;
        let mut layout = Layout::new(last, used, indexed)?;
        let size = layout.size.checked_add(spare).ok_or(Fault::Overflow)?;
        layout.capacity = size;
        input.require_memory(budget, layout.bytes()?)?;
        let (mut buffer, mut guard) = budget
            .storage(host, size, || host.bigint_buffer(size))
            .await?;
        let (location, payload) =
            Location::bind(&mut buffer, size, &mut Fuel::new(host, &mut guard))?;
        let mut parts = layout.split(payload)?;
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
        let unique = if last.get() <= u32::BITS {
            // Small tables never grow an index and may have no spare credit.
            pin!(parts.index(&mut tick)).await
        } else {
            let view = Slots {
                ends: parts.ends,
                limbs: parts.limbs,
            };
            if indexed {
                pin!(view.rebuild(parts.slots, &mut tick)).await
            } else {
                let mut scratch = pin!(Scratch::new(host, &mut guard, count)).await?;
                let words = scratch.borrow()?;
                let unique = view.unique(words, &mut tick);
                // The host destructor can stop the restore. Observe it
                // before the next view of the retained table.
                drop(scratch);
                guard.check(host)?;
                unique
            }
        }
        .map_err(Fault::widen)?;
        if !unique {
            return Err(SnapshotError::Invalid);
        }
        let store = Self {
            issuer: owner.issuer(),
            owner: Some(owner),
            words: Some(Stored {
                buffer,
                account: guard.account().ok_or(Fault::Overflow)?,
                location,
                layout,
            }),
        };
        Fuel::new(host, &mut guard).inspect(store.view())?;
        guard.keep();
        Ok(store)
    }

    /// Borrow existing integers without granting storage or interning access.
    pub fn view(&self) -> Result<View<'_>, Fault<H::Error>> {
        let (view, _) = self.parts()?;
        Ok(View {
            slots: view,
            owner: self.owner,
        })
    }

    fn parts(&self) -> Result<(Slots<'_>, &[u32]), Fault<H::Error>> {
        match &self.words {
            Some(words) => words.layout.parts(words.read()?),
            None => Ok((
                Slots {
                    ends: &[],
                    limbs: &[],
                },
                &[],
            )),
        }
    }
}

impl<H: BigIntHost> Default for BigInts<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// A borrowed table that can rejoin suspended readers after reentry.
pub struct BoundView<'a> {
    owner: BigIntSpace,
    view: View<'a>,
}

impl<'a> BoundView<'a> {
    pub fn get<E>(&self, id: BigIntId) -> Result<BigInt<'a>, Fault<E>> {
        self.view.get(id)
    }

    pub const fn suspend<T>(&self, state: T) -> PendingIntegers<T> {
        PendingIntegers {
            owner: self.owner,
            state,
        }
    }

    pub fn enter<T, E>(&self, pending: PendingIntegers<T>) -> Result<T, Fault<E>> {
        pending.check(self.owner)
    }
}

/// Only the issuing integer table may interpret these saved operands.
#[derive(Clone, Copy)]
pub struct PendingIntegers<T> {
    owner: BigIntSpace,
    state: T,
}

impl<T> PendingIntegers<T> {
    pub fn enter<H>(self, integers: &BigInts<H>) -> Result<T, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        self.check(integers.owner.ok_or(Fault::InvalidState)?)
    }

    fn check<E>(self, owner: BigIntSpace) -> Result<T, Fault<E>> {
        if owner != self.owner {
            return Err(Fault::InvalidState);
        }
        Ok(self.state)
    }
}

impl<T: fmt::Debug> fmt::Debug for PendingIntegers<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PendingIntegers").field(&self.state).finish()
    }
}

/// An exclusive, provisional integer reservation. Dropping it or losing a
/// compare-and-exchange releases the replacement and preserves existing IDs.
#[must_use]
pub struct Prepared<'a, H: BigIntHost> {
    id: BigIntId,
    host: &'a H,
    pending: Pending<'a, H>,
    guard: Reservation<'a>,
}

impl<H: BigIntHost> Prepared<'_, H> {
    const fn id(&self) -> BigIntId {
        self.id
    }

    /// Retire temporary limbs while the result is still provisional. A
    /// cancellation from the host destructor discards the right to publish.
    pub fn release(mut self, scratch: H::BigIntBuffer) -> Result<Self, Fault<H::Error>> {
        drop(scratch);
        self.guard.check(self.host)?;
        Ok(self)
    }

    /// Commit an unconditional dependent write before releasing any
    /// storage. No host callback runs between admission and publication.
    pub fn commit(self, publish: impl FnOnce()) -> Result<BigIntId, Fault<H::Error>> {
        let id = self.id();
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
        self,
        publish: impl FnOnce() -> bool,
    ) -> Result<Option<BigIntId>, Fault<H::Error>> {
        self.publish_if(|_, _| Ok(publish()))
    }

    fn publish_if(
        mut self,
        publish: impl FnOnce(&H, &mut Budget) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Option<BigIntId>, Fault<H::Error>> {
        let id = self.id();
        let mut payer = Fuel::new(self.host, &mut self.guard);
        payer.check()?;
        match self.pending {
            Pending::Replace { table, words } => {
                let old_bytes = match &table.words {
                    Some(old) => size_of_val(payer.inspect(old.read())?),
                    None => 0,
                };
                let bytes = size_of_val(payer.inspect(words.read())?);
                if self.guard.storage_bytes() != bytes {
                    return Err(Fault::Capacity);
                }
                if !self.guard.replace_storage_if(
                    &mut table.words,
                    Some(words),
                    old_bytes,
                    |budget| publish(self.host, budget),
                )? {
                    return Ok(None);
                }
            }
            Pending::Append { buffer, next, slot } => {
                next.parts(payer.inspect(buffer.read())?)?
                    .0
                    .get(id.index())?;
                let parts = next.split(buffer.write(&mut payer)?)?;
                let entry = parts.slots.get_mut(slot).ok_or(Fault::Capacity)?;
                if *entry != 0 {
                    return Err(Fault::InvalidState);
                }
                if !publish(self.host, &mut self.guard)? {
                    return Ok(None);
                }
                *entry = id.index();
                buffer.layout = next;
            }
            Pending::Existing { table, .. } => {
                // Staging a dependent result can change the host's view of a
                // previously valid entry. Zero needs no backing.
                payer.inspect(table.get(id))?;
                if !publish(self.host, &mut self.guard)? {
                    return Ok(None);
                }
            }
        }
        Ok(Some(id))
    }

    /// Inspect work and peak storage charges while publication is pending.
    pub fn budget(&self) -> &Budget {
        &self.guard
    }
}

enum Pending<'a, H: BigIntHost> {
    Existing {
        table: &'a BigInts<H>,
    },
    Append {
        buffer: &'a mut Stored<H::BigIntBuffer>,
        next: Layout,
        slot: usize,
    },
    Replace {
        table: &'a mut BigInts<H>,
        words: Stored<H::BigIntBuffer>,
    },
}

/// The witness belongs to the buffer and never enters the snapshot stream.
struct Stored<B> {
    buffer: B,
    account: Account,
    location: Location,
    layout: Layout,
}

/// Keep both lenders borrowed until the new layout is installed. After
/// the first write the original layout can no longer describe the limbs.
struct Compaction<'a, B> {
    storage: &'a mut Option<Stored<B>>,
    budget: &'a mut Budget,
    retiring: Option<usize>,
}

impl<B> Compaction<'_, B> {
    fn retire(&mut self) -> GcResult {
        let bytes = self.retiring.take().ok_or(Fault::InvalidState)?;
        let _retired = self.storage.take();
        self.budget.release(live::MemoryBytes, bytes)
    }
}

impl<B> Drop for Compaction<'_, B> {
    fn drop(&mut self) {
        if self.retiring.is_some() {
            self.budget.invalidate();
            let _released = self.retire();
        }
    }
}

impl<B: AsRef<[u32]>> Stored<B> {
    fn read<E>(&self) -> Result<&[u32], Fault<E>> {
        let words = self.buffer.as_ref();
        if words.len() != self.layout.capacity
            || Location::of::<B>(ptr::from_ref(&self.buffer).addr(), words) != self.location
        {
            return Err(Fault::Capacity);
        }
        Ok(words)
    }
}

impl<B: AsMut<[u32]>> Stored<B> {
    fn write<H>(&mut self, payer: &mut Fuel<'_, H>) -> Result<&mut [u32], Fault<H::Error>>
    where
        H: BigIntHost<BigIntBuffer = B>,
    {
        self.account.check(payer.budget)?;
        self.lend(|| payer.check())
    }

    fn lend<E>(
        &mut self,
        check: impl FnOnce() -> Result<(), Fault<E>>,
    ) -> Result<&mut [u32], Fault<E>> {
        let owner = ptr::from_ref(&self.buffer).addr();
        let words = self.buffer.as_mut();
        check()?;
        if words.len() != self.layout.capacity || Location::of::<B>(owner, words) != self.location {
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
    fn bind<'b, H>(
        buffer: &'b mut H::BigIntBuffer,
        count: usize,
        payer: &mut Fuel<'_, H>,
    ) -> Result<(Self, &'b mut [u32]), Fault<H::Error>>
    where
        H: BigIntHost,
    {
        let owner = ptr::from_ref(buffer).addr();
        let words = writable(buffer, count, payer)?;
        Ok((Self::of::<H::BigIntBuffer>(owner, words), words))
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
    owner: Option<BigIntSpace>,
    slots: Slots<'a>,
}

impl<'a> View<'a> {
    pub fn get<E>(&self, id: BigIntId) -> Result<BigInt<'a>, Fault<E>> {
        if !id.belongs_to(self.owner) {
            return Err(Fault::InvalidState);
        }
        self.slots.get(id.index())
    }
}

struct Slots<'a> {
    ends: &'a [u32],
    limbs: &'a [u32],
}

impl<'a> Slots<'a> {
    fn get<E>(&self, id: u32) -> Result<BigInt<'a>, Fault<E>> {
        if id == 0 {
            return Ok(BigInt::ZERO);
        }
        let index = usize::try_from(id).map_err(|_| Fault::Overflow)?;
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

    async fn find<'v, E>(
        &self,
        slots: &[u32],
        value: BigInt<'v>,
        tick: &mut impl Work<Fault<E>>,
    ) -> Result<Search<'v>, Fault<E>> {
        if slots.is_empty() {
            let last = u32::try_from(self.ends.len()).map_err(|_| Fault::Overflow)?;
            for index in 1..=last {
                if pin!(self.get(index)?.compare(value, tick)).await? == Ordering::Equal {
                    return Ok(Search::Found(index));
                }
            }
            return Ok(Search::Vacant(Vacant { value, slot: 0 }));
        }
        let mask = slots.len().saturating_sub(1);
        let mut slot = pin!(bucket(value, mask, tick)).await?;
        for _ in slots {
            tick.step().await?;
            let &index = slots.get(slot).ok_or(Fault::Capacity)?;
            if index == 0 {
                return Ok(Search::Vacant(Vacant { value, slot }));
            }
            if pin!(self.get(index)?.compare(value, tick)).await? == Ordering::Equal {
                return Ok(Search::Found(index));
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
        let value = |id| self.get::<Infallible>(id);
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
            let value = self.get(index)?;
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

enum Search<'a> {
    Found(u32),
    Vacant(Vacant<'a>),
}

struct Vacant<'a> {
    value: BigInt<'a>,
    slot: usize,
}

// Indexed arrays grow independently by powers of two. The layout follows
// from live counts. Collection can retain allocation beyond the live layout.
#[derive(Clone, Copy)]
struct Layout {
    last: NonZeroU32,
    used: usize,
    capacity: usize,
    start: usize,
    slots: usize,
    size: usize,
}

impl Layout {
    fn new<E>(last: NonZeroU32, used: usize, indexed: bool) -> Result<Self, Fault<E>> {
        let count = usize::try_from(last.get()).map_err(|_| Fault::Overflow)?;
        let (start, capacity, buckets) = if indexed {
            let ids = count.checked_next_power_of_two().ok_or(Fault::Overflow)?;
            let limbs = used.checked_next_power_of_two().ok_or(Fault::Overflow)?;
            (ids, limbs, ids.checked_mul(2).ok_or(Fault::Overflow)?)
        } else {
            (count, used, 0)
        };
        let slots = start.checked_add(capacity).ok_or(Fault::Overflow)?;
        let size = slots.checked_add(buckets).ok_or(Fault::Overflow)?;
        Ok(Self {
            last,
            used,
            capacity: size,
            start,
            slots,
            size,
        })
    }

    const fn indexed(self) -> bool {
        self.slots != self.size
    }

    fn count<E>(self) -> Result<usize, Fault<E>> {
        usize::try_from(self.last.get()).map_err(|_| Fault::Overflow)
    }

    fn bytes<E>(self) -> Result<usize, Fault<E>> {
        self.capacity
            .checked_mul(size_of::<u32>())
            .ok_or(Fault::Overflow)
    }

    fn parts<E>(self, words: &[u32]) -> Result<(Slots<'_>, &[u32]), Fault<E>> {
        let ends = words.get(..self.count()?).ok_or(Fault::Capacity)?;
        let limbs = words
            .get(self.start..self.slots)
            .and_then(|words| words.get(..self.used))
            .ok_or(Fault::Capacity)?;
        let slots = words.get(self.slots..self.size).ok_or(Fault::Capacity)?;
        Ok((Slots { ends, limbs }, slots))
    }

    fn split<E>(self, words: &mut [u32]) -> Result<Parts<'_>, Fault<E>> {
        let (body, slots) = words
            .get_mut(..self.size)
            .ok_or(Fault::Capacity)?
            .split_at_mut_checked(self.slots)
            .ok_or(Fault::Capacity)?;
        let (ends, limbs) = body
            .split_at_mut_checked(self.start)
            .ok_or(Fault::Capacity)?;
        Ok(Parts {
            ends: ends.get_mut(..self.count()?).ok_or(Fault::Capacity)?,
            limbs: limbs.get_mut(..self.used).ok_or(Fault::Capacity)?,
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
        let view = Slots {
            ends: self.ends,
            limbs: self.limbs,
        };
        for prior in 0..view.ends.len() {
            let index = u32::try_from(prior)
                .map_err(|_| Fault::Overflow)?
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let value = view.get(index)?;
            let previous = Slots {
                ends: view.ends.get(..prior).ok_or(Fault::Capacity)?,
                limbs: view.limbs,
            };
            let Search::Vacant(Vacant { slot, .. }) =
                pin!(previous.find(self.slots, value, tick)).await?
            else {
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

impl<H: Host> Fuel<'_, H> {
    /// Observe cancellation while copying limbs whose work is already paid.
    pub fn check(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.check(self.host)
    }

    /// Poll even a rejected host view before another loan can clear the stop.
    fn inspect<T>(&mut self, view: Result<T, Fault<H::Error>>) -> Result<T, Fault<H::Error>> {
        self.check()?;
        view
    }

    /// Charge one synchronous conversion step to the scratch allocation's payer.
    pub fn charge(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)
    }
}

impl<H: Host, E> Work<Fault<E>> for Fuel<'_, H> {
    async fn step(&mut self) -> Result<(), Fault<E>> {
        if !self.budget.try_fuel(self.host).map_err(Stop::fault)? {
            pin!(self.budget.fuel(self.host, 1))
                .await
                .map_err(Stop::fault)?;
        }
        Ok(())
    }
}

/// Private to the storage and dependent-result libraries. Only stage writes
/// in an owned heap batch. Its final checked write runs while the integer
/// backing and any replacement refund are both still borrowed.
pub fn stage<H, T, P>(
    mut prepared: Prepared<'_, H>,
    create: impl FnOnce(&H, &mut Budget, BigIntId) -> Result<(T, P), Fault<H::Error>>,
) -> Result<T, Fault<H::Error>>
where
    H: BigIntHost,
    P: FnOnce(&H, &mut Budget) -> Result<(), Fault<H::Error>>,
{
    let id = prepared.id();
    let (result, publish) = create(prepared.host, &mut prepared.guard, id)?;
    prepared.publish_if(|host, budget| {
        publish(host, budget)?;
        Ok(true)
    })?;
    Ok(result)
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
fn writable<'b, H>(
    buffer: &'b mut H::BigIntBuffer,
    count: usize,
    payer: &mut Fuel<'_, H>,
) -> Result<&'b mut [u32], Fault<H::Error>>
where
    H: BigIntHost,
{
    let words = buffer.as_mut();
    payer.check()?;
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
