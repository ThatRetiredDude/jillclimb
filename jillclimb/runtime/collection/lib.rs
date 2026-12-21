//! ECMA-262 §24 keyed collections. A digital search tree indexes interned
//! keys. A separate forward list preserves insertion order for live cursors.
#![no_std]

#[expect(
    clippy::inline_modules,
    reason = "seal resident records in this crate root"
)]
mod resident {
    use super::{Fault, Slot, offset};
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

    #[derive(Default)]
    pub struct CollectionSlot {
        row: u64,
        slot: Slot,
    }

    /// A fresh contiguous range ties each resident row to its buffer and position.
    /// Replacements and restore issue new ranges without persisting host authority.
    #[derive(Clone, Copy)]
    pub struct Rows {
        first: u64,
        rewound: usize,
    }

    impl Rows {
        pub(super) const EMPTY: Self = Self {
            first: 0,
            rewound: 0,
        };

        pub(super) fn issue<E>(count: usize) -> Result<Self, Fault<E>> {
            static LEFT: AtomicU64 = AtomicU64::new(u64::MAX);
            let count = u64::try_from(count).map_err(|_| Fault::Overflow)?;
            LEFT.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(count))
                .map(|first| Self { first, rewound: 0 })
                .map_err(|_| Fault::Overflow)
        }

        pub(super) const fn issued(self) -> bool {
            self.first != 0
        }

        fn row<E>(self, pos: usize) -> Result<u64, Fault<E>> {
            let pos = u64::try_from(pos).map_err(|_| Fault::Overflow)?;
            self.first
                .checked_sub(pos)
                .filter(|row| *row != 0)
                .ok_or(Fault::InvalidState)
        }

        /// A failed batch hides its suffix. Reuse must consume the old
        /// move-only row before issuing the same number again.
        pub(super) fn rewind(&mut self, used: &mut usize, start: usize) {
            self.rewound = self.rewound.max(*used);
            *used = start;
        }

        pub(super) fn placement<E>(
            self,
            target: &mut CollectionSlot,
            pos: usize,
        ) -> Result<Placement<'_>, Fault<E>> {
            let row = self.row(pos)?;
            // The host can move another live row into a spare slot.
            // Only rollback may reuse a numbered row, in its original position.
            let valid = if pos < self.rewound {
                target.row == row
            } else {
                target.row == 0
            };
            if !valid {
                return Err(Fault::InvalidState);
            }
            Ok(Placement { row, target })
        }

        pub(super) fn read<E>(self, slot: &CollectionSlot, pos: usize) -> Result<Slot, Fault<E>> {
            if slot.row != self.row(pos)? {
                return Err(Fault::InvalidState);
            }
            Ok(slot.slot)
        }

        pub(super) fn write<E>(
            self,
            slot: &mut CollectionSlot,
            index: u32,
        ) -> Result<&mut Slot, Fault<E>> {
            if slot.row != self.row(offset(index)?)? {
                return Err(Fault::InvalidState);
            }
            Ok(&mut slot.slot)
        }
    }

    /// Keep the admitted writable row borrowed through publication.
    pub struct Placement<'a> {
        row: u64,
        target: &'a mut CollectionSlot,
    }

    impl Placement<'_> {
        pub(super) const fn install(self, slot: Slot) {
            *self.target = CollectionSlot {
                row: self.row,
                slot,
            };
        }
    }
}

use core::convert::Infallible;
use core::error::Error;
use core::marker::PhantomData;
use core::num::NonZeroU32;
use core::pin::pin;

use climb_identity::Identity;
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Metered;
use jillclimb_integer_id::{IntegerBank, IntegerSlot};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Reservation, Resource, Stop};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, StringId, SymbolId, Value};

use resident::Rows;

pub use resident::CollectionSlot;

const COPY_CHUNK: usize = 256;

/// Supply exclusive storage for Map, Set and weak collection entries.
/// Both views must expose the same slots, initially `CollectionSlot::default()`.
pub trait CollectionHost: Sync {
    type Error: Error + Send + 'static;
    type CollectionBuffer: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]> + Send;

    fn collection_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::CollectionBuffer, Self::Error>> + Send;
}

/// Select collection storage after memory and host-operation admission.
/// The instance owns cancellation and the conversion of provider errors.
pub trait CollectionAccess: Cancellation {
    type CollectionError: Error + Send + 'static;
    type Tables: CollectionHost<Error: Into<Self::CollectionError>>;

    fn collection_provider(&self) -> &Self::Tables;
}

impl<P: CollectionHost + Cancellation> CollectionAccess for P {
    type CollectionError = P::Error;
    type Tables = P;

    fn collection_provider(&self) -> &P {
        self
    }
}

/// Runtime projection. Stored tables depend only on the buffer and error types.
pub type Collections<H> = KeyedTables<
    <<H as CollectionAccess>::Tables as CollectionHost>::CollectionBuffer,
    <H as CollectionAccess>::CollectionError,
>;

/// Entries can refer forward to the heap. The decoded tables cannot be
/// queried or mutated until these references have been resolved.
pub struct Unlinked<T>(T);

impl<B, E> Unlinked<KeyedTables<B, E>>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    /// Check every outgoing heap reference. The realm checks the reverse
    /// links from each collection object and iterator before publication.
    pub fn link<H, R>(
        self,
        budget: &Budget,
        input: &mut Decoder<'_, H, R>,
        owner: impl Fn(ObjectId, CollectionId) -> Result<bool, Fault<E>>,
        value: impl Fn(Value) -> Result<bool, Fault<E>>,
        weak_symbol: impl Fn(SymbolId) -> Result<bool, Fault<E>>,
    ) -> Result<KeyedTables<B, E>, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        self.0.buffer.check_payer(budget)?;
        budget.status()?;
        self.0.validate(input, owner, value, weak_symbol)?;
        input.check()?;
        Ok(self.0)
    }
}

/// Publication into a paired store requires the original heap identity.
/// A standalone table cannot later be used to bypass that heap's owner list.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Owners {
    Standalone,
    Heap(Identity),
}

/// Flat storage shared by the realm's collections. The heap owns objects,
/// interned strings and symbols. The integer store interns `BigInt` values.
// Strong entries pin insertion order for cursors. Weak entries have no
// cursors and the collector can relocate them beyond the last pinned slot.
pub struct KeyedTables<B, E> {
    integers: IntegerBank,
    buffer: Metered<B>,
    rows: Rows,
    owners: Owners,
    used: usize,
    error: PhantomData<fn() -> E>,
}

impl<B, E> KeyedTables<B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    pub const fn new() -> Self {
        Self {
            buffer: Metered::empty(),
            rows: Rows::EMPTY,
            integers: IntegerBank::EMPTY,
            owners: Owners::Standalone,
            used: 0,
            error: PhantomData,
        }
    }

    /// Even a table without published owners can hold paid storage.
    pub fn check_payer(&self, budget: &Budget) -> Result<(), Fault<E>> {
        self.buffer.check_payer(budget)
    }

    /// A bare store may only join a new heap before it publishes any owners.
    pub fn matches_heap(&self, heap: Option<Identity>) -> bool {
        match heap {
            None => self.used == 0 && self.owners == Owners::Standalone,
            Some(id) => self.owners == Owners::Heap(id),
        }
    }

    /// Bind the receiving store after checking its outgoing heap links.
    /// The realm still checks the reverse links before publication.
    pub fn link_heap(&mut self, heap: Identity) -> Result<(), Fault<E>> {
        if self.used == 0 || self.owners != Owners::Standalone {
            return Err(Fault::InvalidState);
        }
        self.owners = Owners::Heap(heap);
        Ok(())
    }

    pub const fn gc_len(&self) -> GcResult<usize> {
        if self.used != 0 && !self.rows.issued() {
            return Err(Fault::InvalidState);
        }
        Ok(self.used)
    }

    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult<CollectionTrace<'_, B, E>> {
        let key = gc.bind(Space::Collection, self.gc_len()?)?;
        Ok(CollectionTrace { tables: self, key })
    }

    /// Mark only the current list. A live iterator also marks the position
    /// it last visited, even when that entry has been deleted or cleared.
    fn gc_visit(&self, index: u32, gc: &mut Gc<'_>) -> GcResult {
        match self.slot(index)? {
            Slot::Table(table) => {
                gc.object(table.owner)?;
                let mut next = table.first;
                while let Some(id) = next {
                    gc.check()?;
                    let item = self.item(CollectionId(index), id)?;
                    if item.value.is_some() {
                        if table.kind.is_weak() {
                            item.mark_weak(id, gc, self.integers)?;
                        } else {
                            gc.index(Space::Collection, id.get())?;
                        }
                    }
                    next = item.next;
                    if next.is_some_and(|next| next <= id) {
                        return Err(Fault::InvalidState);
                    }
                }
            }
            // A table or a cursor marks the header before we scan its
            // entries. Reject an isolated position before rebuilding links.
            Slot::Item(Item { owner, .. }) | Slot::Cleared(owner)
                if gc.mapped(Space::Collection, owner.0)?.is_none() =>
            {
                return Err(Fault::InvalidState);
            }
            Slot::Item(item) => {
                let table = self.table(item.owner)?;
                if table.first.is_some_and(|first| index >= first.get()) {
                    gc.value(item.key.read(self.integers))?;
                    if let Some(value) = item.value {
                        gc.value(value.read(self.integers))?;
                    }
                }
            }
            Slot::Cleared(_) => {}
            Slot::Empty => return Err(Fault::InvalidState),
        }
        Ok(())
    }

    /// Rebuild in original insertion order. Relocated keys can have
    /// different search paths, so copying tree links would corrupt lookups.
    fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        self.buffer.check_payer(budget)?;
        budget.status()?;
        let mut rebuild = Rebuild {
            integers: self.integers,
            rows: self.rows,
            count: self.used,
            tables: self,
        };
        rebuild.tables.rebuild(gc, budget, &mut rebuild.rows)?;
        rebuild.integers = rebuild.tables.integers;
        rebuild.rows = rebuild.tables.rows;
        rebuild.count = rebuild.tables.used;
        Ok(())
    }

    fn rebuild(&mut self, gc: &mut Gc<'_>, budget: &mut Budget, original: &mut Rows) -> GcResult {
        let count = self.used;
        // Cleared positions need only their owner. Classify them before
        // replacing any old header with the compacted table.
        for index in 0..count {
            gc.check()?;
            let id = u32::try_from(index).map_err(|_| Fault::Overflow)?;
            if gc.mapped(Space::Collection, id)?.is_some()
                && let Slot::Item(item) = self.slot(id)?
                && self
                    .table(item.owner)?
                    .first
                    .is_none_or(|first| id < first.get())
            {
                let slot = self
                    .buffer
                    .write_funded(gc.cancellation(), budget)?
                    .get_mut(index)
                    .ok_or(Fault::Capacity)?;
                *self.rows.write(slot, id)? = Slot::Cleared(item.owner);
                *original = Rows::EMPTY;
            }
        }
        let old_integers = core::mem::replace(&mut self.integers, IntegerBank::EMPTY);
        self.rows.rewind(&mut self.used, 0);
        for index in 0..count {
            gc.check()?;
            let id = u32::try_from(index).map_err(|_| Fault::Overflow)?;
            if gc.mapped(Space::Collection, id)?.is_none() {
                continue;
            }
            let row = self.buffer.read()?.get(index).ok_or(Fault::Capacity)?;
            let slot = self.rows.read(row, index)?;
            let next = match slot {
                Slot::Table(table) => {
                    if table.id.0 != id {
                        return Err(Fault::InvalidState);
                    }
                    let new = CollectionId(u32::try_from(self.used).map_err(|_| Fault::Overflow)?);
                    Slot::Table(Table::new(new, gc.object(table.owner)?, table.kind))
                }
                Slot::Cleared(mut owner) => {
                    owner.gc(gc)?;
                    Slot::Cleared(owner)
                }
                Slot::Item(mut item) => {
                    item.owner.gc(gc)?;
                    let key = gc.value(item.key.read(old_integers))?;
                    let value = item
                        .value
                        .map(|v| gc.value(v.read(old_integers)))
                        .transpose()?;
                    let Entry::Vacant(entry) = self.search_entry(item.owner, key, || gc.check())?
                    else {
                        return Err(Fault::InvalidState);
                    };
                    gc.check()?;
                    entry.append(gc.cancellation(), budget, value)?;
                    continue;
                }
                Slot::Empty => return Err(Fault::InvalidState),
            };
            let slot = self
                .buffer
                .write_funded(gc.cancellation(), budget)?
                .get_mut(self.used)
                .ok_or(Fault::Capacity)?;
            self.rows.placement(slot, self.used)?.install(next);
            *original = Rows::EMPTY;
            self.used = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if self.used == 0 {
            let bytes = core::mem::size_of_val(self.buffer.read()?);
            let refund = budget.memory_refund(bytes)?;
            *original = Rows::EMPTY;
            self.buffer = Metered::empty();
            self.rows = Rows::EMPTY;
            refund.commit();
        }
        Ok(())
    }

    /// Tables and strong cursors address stable slots. After the last
    /// such slot, deleted weak entries can be discarded and live entries
    /// packed. Rebuild their search links in private storage before commit.
    pub async fn collect<H>(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        self.buffer.check_payer(budget)?;
        let mut pinned = self.used;
        let mut count = self.used;
        while let Some(index) = pinned.checked_sub(1) {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let Slot::Item(item) = self.slot(u32::try_from(index).map_err(|_| Fault::Overflow)?)?
            else {
                break;
            };
            if !self.kind(item.owner)?.is_weak() {
                break;
            }
            pinned = index;
            if item.value.is_none() {
                count = count.checked_sub(1).ok_or(Fault::InvalidState)?;
            }
        }
        if count == self.used {
            return Ok(());
        }
        let old = self
            .buffer
            .capacity()
            .checked_mul(size_of::<CollectionSlot>())
            .ok_or(Fault::Overflow)?;
        let (buffer, mut guard) = pin!(Self::request(host, budget, count)).await?;
        let mut fresh = Self {
            buffer,
            rows: Rows::issue(count)?,
            integers: self.integers,
            owners: self.owners,
            ..Self::new()
        };
        for index in 0..self.used {
            guard.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let slot = self.slot(u32::try_from(index).map_err(|_| Fault::Overflow)?)?;
            let retained = match slot {
                Slot::Table(t) if t.kind.is_weak() => {
                    Slot::Table(Table::new(t.id, t.owner, t.kind))
                }
                Slot::Item(item) if self.kind(item.owner)?.is_weak() => {
                    if index < pinned || item.value.is_some() {
                        let EntryEdit {
                            entry: Entry::Vacant(slot),
                            budget,
                        } = fresh.entry(
                            host,
                            &mut guard,
                            item.owner,
                            item.key.read(self.integers),
                        )?
                        else {
                            return Err(Fault::InvalidState);
                        };
                        slot.append(host, budget, item.value.map(|v| v.read(self.integers)))
                            .map_err(Fault::widen)?;
                    }
                    continue;
                }
                Slot::Table(_) | Slot::Cleared(_) | Slot::Item(_) => slot,
                Slot::Empty => return Err(Fault::InvalidState),
            };
            if fresh.used != index {
                return Err(Fault::InvalidState);
            }
            let place = fresh
                .buffer
                .write_funded(host, &mut guard)?
                .get_mut(index)
                .ok_or(Fault::Capacity)?;
            fresh.rows.placement(place, index)?.install(retained);
            fresh.used = index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if fresh.used != count {
            return Err(Fault::InvalidState);
        }
        guard.poll(host).map_err(Stop::fault)?;
        guard.replace_storage(self, fresh, old)?;
        budget.poll(host).map_err(Stop::fault)
    }

    /// Reserve additional entries, charging both buffers throughout growth.
    pub async fn reserve<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        pin!(self.reserve_with_object(host, budget, additional, async |_| Ok(()))).await
    }

    /// Keep replacement collection storage provisional until the owning
    /// object's heap reservation also succeeds. Neither service publishes
    /// guest data. A failed or dropped second request drops this replacement.
    pub async fn reserve_with_object<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
        reserve_object: impl AsyncFnOnce(&mut Budget) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        budget.poll(host).map_err(Stop::fault)?;
        self.buffer.check_payer(budget)?;
        let Some(Growth { count, old_bytes }) =
            self.growth(budget, additional).map_err(Fault::widen)?
        else {
            pin!(reserve_object(budget)).await?;
            return budget.poll(host).map_err(Stop::fault);
        };
        let (mut slots, mut guard) = pin!(Self::request(host, budget, count)).await?;
        let rows = Rows::issue(count)?;
        self.copy_entries(host, &mut guard, &mut slots, rows)
            .map_err(Fault::widen)?;
        pin!(reserve_object(&mut guard)).await?;
        guard.poll(host).map_err(Stop::fault)?;
        // Publish the row identities and their storage together. Both
        // allocations stay funded until the old host buffer retires.
        let fresh = Self {
            buffer: slots,
            rows,
            ..*self
        };
        guard.replace_storage(self, fresh, old_bytes)?;
        budget.poll(host).map_err(Stop::fault)
    }

    async fn request<'a, H>(
        host: &H,
        budget: &'a mut Budget,
        count: usize,
    ) -> Result<(Metered<B>, Reservation<'a>), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        pin!(Metered::reserve(host, budget, count, || {
            host.collection_provider().collection_buffer(count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))
    }

    fn growth(
        &self,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<Option<Growth>, Fault<Infallible>> {
        let needed = self
            .gc_len()?
            .checked_add(additional)
            .ok_or(Fault::Overflow)?;
        let old = self.buffer.capacity();
        if needed <= old {
            return Ok(None);
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let count = budget.growth::<CollectionSlot, _>(old, needed, bound)?;
        let old_bytes = old
            .checked_mul(size_of::<CollectionSlot>())
            .ok_or(Fault::Overflow)?;
        Ok(Some(Growth { count, old_bytes }))
    }

    fn copy_entries(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        slots: &mut Metered<B>,
        rows: Rows,
    ) -> Result<(), Fault<Infallible>> {
        let source = self
            .buffer
            .read()?
            .get(..self.used)
            .ok_or(Fault::Capacity)?;
        let mut target = slots
            .write_funded(cancel, budget)?
            .get_mut(..self.used)
            .ok_or(Fault::Capacity)?;
        let mut pos = 0usize;
        for src in source.chunks(COPY_CHUNK) {
            let (dst, rest) = target
                .split_at_mut_checked(src.len())
                .ok_or(Fault::Capacity)?;
            target = rest;
            budget
                .spend(cancel, Resource::Fuel, src.len())
                .map_err(Stop::fault)?;
            for (from, to) in src.iter().zip(dst) {
                rows.placement(to, pos)?.install(self.rows.read(from, pos)?);
                pos = pos.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        budget.poll(cancel).map_err(Stop::fault)
    }

    /// Publish an empty table after reserving one slot. Create its owner
    /// inside a heap batch, committing the batch only on success.
    pub fn create(
        &mut self,
        owners: Owners,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        kind: Kind,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<ObjectId, Fault<E>> {
        self.buffer.check_payer(budget)?;
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        if self.used != 0 && self.owners != owners {
            return Err(Fault::InvalidState);
        }
        let next = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        let id = CollectionId(u32::try_from(self.used).map_err(|_| Fault::Overflow)?);
        let slots = self.buffer.write_funded(cancel, budget)?;
        let slot = slots.get_mut(self.used).ok_or(Fault::Capacity)?;
        let place = self.rows.placement(slot, self.used)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let object = owner(id, budget)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        place.install(Slot::Table(Table::new(id, object, kind)));
        self.used = next;
        self.owners = owners;
        Ok(object)
    }

    /// Copy an intrinsic Set without consulting guest methods. Reserve
    /// one header plus the source size and wrap the owner in a heap batch.
    /// Every link written by this operation belongs to the new suffix.
    pub fn copy_set(
        &mut self,
        owners: Owners,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        source: CollectionId,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        if self.kind(source)? != Kind::Set {
            return Err(Fault::InvalidState);
        }
        self.initialize(
            owners,
            cancel,
            budget,
            Kind::Set,
            owner,
            |tables, budget, target| {
                let mut iter = CollectionIterator::new(source, Mode::Values);
                while let Some((key, value)) = tables.next(cancel, budget, &mut iter)? {
                    tables
                        .insertion(owners, target, key, value)?
                        .reserved(cancel, budget)?;
                }
                Ok(())
            },
        )
    }

    /// Atomically install a new Map and its first entry. Reserve two table
    /// slots and stage the value and owner together in a single heap batch.
    pub fn map_entry(
        &mut self,
        owners: Owners,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        key: Value,
        value: Value,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        self.initialize(
            owners,
            cancel,
            budget,
            Kind::Map,
            owner,
            |tables, budget, target| {
                tables
                    .insertion(owners, target, key, value)?
                    .reserved(cancel, budget)
            },
        )
    }

    /// Only write links into the new suffix so rollback leaves earlier
    /// tables, their cursors, and all published owners untouched.
    fn initialize(
        &mut self,
        owners: Owners,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        kind: Kind,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
        fill: impl FnOnce(&mut Self, &mut Budget, CollectionId) -> Result<(), Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        let start = self.used;
        let target = CollectionId(u32::try_from(start).map_err(|_| Fault::Overflow)?);
        let mut pending = Suffix {
            previous: Some(self.owners),
            start,
            tables: self,
        };
        pending.tables.create(owners, cancel, budget, kind, owner)?;
        fill(pending.tables, budget, target)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        pending.previous = None;
        Ok(target)
    }

    /// Assign in a strong collection without growing the buffer. A caller
    /// can publish this as the final operation of a pre-reserved transaction.
    pub fn set_reserved(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
        value: Value,
    ) -> Result<(), Fault<E>> {
        self.insertion(Owners::Standalone, id, key, value)?
            .reserved(cancel, budget)
    }

    pub fn owner(&self, id: CollectionId) -> Result<ObjectId, Fault<E>> {
        Ok(self.table(id)?.owner)
    }

    pub fn kind(&self, id: CollectionId) -> Result<Kind, Fault<E>> {
        Ok(self.table(id)?.kind)
    }

    pub fn size(&self, id: CollectionId) -> Result<u32, Fault<E>> {
        Ok(self.table(id)?.size)
    }

    pub fn get(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
    ) -> Result<Option<Value>, Fault<E>> {
        let found = self.lookup(cancel, budget, id, key)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        Ok(found.value())
    }

    /// A paired store requires the identity held privately by the heap.
    pub fn insertion(
        &mut self,
        owners: Owners,
        id: CollectionId,
        key: Value,
        value: Value,
    ) -> Result<Insertion<'_, B, E>, Fault<E>> {
        if self.owners != owners {
            return Err(Fault::InvalidState);
        }
        Ok(Insertion {
            tables: self,
            id,
            key,
            value,
        })
    }

    /// Store a value in a standalone collection.
    pub async fn set<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
        value: Value,
    ) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        let insertion = self.insertion(Owners::Standalone, id, key, value)?;
        pin!(insertion.put(host, budget)).await
    }

    pub fn delete(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
    ) -> Result<bool, Fault<E>> {
        self.buffer.check_payer(budget)?;
        let found = self.lookup(cancel, budget, id, key)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let Search::Occupied { index, .. } = found else {
            return Ok(false);
        };
        let entry = self.occupied_mut(cancel, budget, id, index, key)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        *entry.size = entry.size.checked_sub(1).ok_or(Fault::InvalidState)?;
        *entry.value = None;
        Ok(true)
    }

    pub fn clear(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
    ) -> Result<(), Fault<E>> {
        self.buffer.check_payer(budget)?;
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        let rows = self.rows;
        let slot = self
            .slots_mut(cancel, budget)?
            .get_mut(offset(id.0)?)
            .ok_or(Fault::InvalidState)?;
        let table = rows.write(slot, id.0)?.table_mut(id)?;
        if table.kind.is_weak() {
            return Err(Fault::InvalidState);
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        *table = Table::new(id, table.owner, table.kind);
        Ok(())
    }

    /// A cursor remembers the last visited position. New entries are visible
    /// until exhaustion, even when clear has discarded the old list.
    pub fn next(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        iter: &mut CollectionIterator,
    ) -> Result<Option<(Value, Value)>, Fault<E>> {
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        let id = iter.collection;
        let table = self.table(id)?;
        // Portable cursors may have been decoded or issued by another store.
        if !table.kind.can_iterate(iter.mode) {
            return Err(Fault::InvalidState);
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        let mut next = match iter.cursor {
            Cursor::Done => return Ok(None),
            Cursor::Start => table.first,
            Cursor::After(after) => {
                if table.first.is_some_and(|first| after >= first) {
                    self.item(id, after)?.next
                } else {
                    // Clear keeps former items in place. Restore can replace
                    // them with cleared rows, but both must name this table.
                    if !matches!(
                        self.slot(after.get())?,
                        Slot::Item(Item { owner, .. }) | Slot::Cleared(owner) if owner == id
                    ) {
                        return Err(Fault::InvalidState);
                    }
                    table.first
                }
            }
        };
        while let Some(index) = next {
            budget
                .spend(cancel, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let item = self.item(id, index)?;
            if let Some(value) = item.value.map(|v| v.read(self.integers)) {
                budget.poll(cancel).map_err(Stop::fault)?;
                iter.cursor = Cursor::After(index);
                return Ok(Some((item.key.read(self.integers), value)));
            }
            next = item.next;
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        iter.cursor = Cursor::Done;
        Ok(None)
    }

    /// Save logical positions and keys. Never accept tree or list links from
    /// the stream. Deleted keys in the current list still affect path length
    /// and therefore fuel. Older lists need only retain cursor ownership.
    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<E, W::Error>>
    where
        H: Host<Error = E>,
        W: Writer,
    {
        self.gc_len().map_err(Fault::widen)?;
        self.buffer.check_payer(out.budget())?;
        let capacity = self.buffer.read()?.len();
        out.begin("collections")?;
        out.named_size("used", self.used)?;
        out.named_size("capacity", capacity)?;
        for position in 0..self.used {
            let index = u32::try_from(position).map_err(|_| Fault::Overflow)?;
            out.begin("collection_slot")?;
            let cleared = match self.snapshot_slot(index)? {
                Slot::Table(table) => {
                    out.named_u8(
                        "kind",
                        match table.kind {
                            Kind::Map => 0,
                            Kind::Set => 1,
                            Kind::WeakMap => 2,
                            Kind::WeakSet => 3,
                        },
                    )?;
                    out.named_u32("owner_id", table.owner.index())?;
                    out.end()?;
                    continue;
                }
                Slot::Cleared(owner) => owner,
                Slot::Item(item) => {
                    let table = self.table(item.owner)?;
                    if table.first.is_some_and(|first| index >= first.get()) {
                        item.write_snapshot(out, table.kind, self.integers)?;
                        out.end()?;
                        continue;
                    }
                    item.owner
                }
                Slot::Empty => return Err(SnapshotError::Invalid),
            };
            out.named_u8("kind", 4)?;
            out.named_u32("owner_id", cleared.0)?;
            out.end()?;
        }
        out.end()
    }

    /// The isolated realm must validate both directions of heap references
    /// before publishing this store. Restore preserves exact growth capacity.
    pub async fn read_snapshot<H, R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Unlinked<Self>, SnapshotError<E, R::Error>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>
            + Host<Error = E>,
        R: Reader,
    {
        input.begin("collections")?;
        let used = input.named_size("used")?;
        let capacity = input.named_size("capacity")?;
        if used > capacity || u32::try_from(capacity).is_err() {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(used.checked_mul(5).ok_or(Fault::Overflow)?)?;
        input.require_memory(
            budget,
            capacity
                .checked_mul(size_of::<CollectionSlot>())
                .ok_or(Fault::Overflow)?,
        )?;
        if capacity == 0 {
            input.end()?;
            return Ok(Unlinked(Self::new()));
        }
        let (slots, mut guard) = pin!(Self::request(host, budget, capacity)).await?;
        let mut result = Self {
            buffer: slots,
            rows: Rows::issue(capacity)?,
            integers: IntegerBank::EMPTY,
            owners: Owners::Standalone,
            used: 0,
            error: PhantomData,
        };
        for _ in 0..used {
            input.begin("collection_slot")?;
            result.read_record(host, &mut guard, input)?;
            input.end()?;
        }
        input.end()?;
        guard.poll(host).map_err(Stop::fault)?;
        guard.keep();
        Ok(Unlinked(result))
    }

    fn read_record<H, R>(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        let tag = input.named_u8("kind")?;
        let owner = input.named_u32("owner_id")?;
        let record = match tag {
            0..=3 => {
                let kind = match tag {
                    0 => Kind::Map,
                    1 => Kind::Set,
                    2 => Kind::WeakMap,
                    _ => Kind::WeakSet,
                };
                let id = CollectionId(u32::try_from(self.used).map_err(|_| Fault::Overflow)?);
                Slot::Table(Table::new(id, ObjectId::new(owner), kind))
            }
            4 | 5 => {
                let id = CollectionId(owner);
                let table = self.table(id).map_err(SnapshotError::link)?;
                if tag == 4 {
                    if table.kind.is_weak() || table.first.is_some() {
                        return Err(SnapshotError::Invalid);
                    }
                    Slot::Cleared(id)
                } else {
                    let key = input.named_value("key")?;
                    if key.same_value(Value::Number(-0.0))
                        || table.kind.is_weak()
                            && !matches!(key, Value::Object(_) | Value::Symbol(_))
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    let value = if !input.named_flag("has_value")? {
                        None
                    } else if table.kind.is_set() {
                        Some(key)
                    } else {
                        Some(input.named_value("value")?)
                    };
                    let Entry::Vacant(slot) = self.search_entry(id, key, || input.check())? else {
                        return Err(SnapshotError::Invalid);
                    };
                    budget.poll(cancel).map_err(Stop::fault)?;
                    slot.append(cancel, budget, value).map_err(Fault::widen)?;
                    return Ok(());
                }
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let slots = self.buffer.write_funded(cancel, budget)?;
        let slot = slots.get_mut(self.used).ok_or(Fault::Capacity)?;
        self.rows.placement(slot, self.used)?.install(record);
        self.used = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    /// Check every outgoing heap reference. The realm checks the reverse
    /// links from each collection object and iterator before publication.
    pub fn validate<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: impl Fn(ObjectId, CollectionId) -> Result<bool, Fault<E>>,
        value: impl Fn(Value) -> Result<bool, Fault<E>>,
        weak_symbol: impl Fn(SymbolId) -> Result<bool, Fault<E>>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        for position in 0..self.used {
            input.check()?;
            let index = u32::try_from(position).map_err(|_| Fault::Overflow)?;
            match self.snapshot_slot(index)? {
                Slot::Table(t) => {
                    SnapshotError::require_link(owner(t.owner, CollectionId(index)))?;
                }
                Slot::Item(item) => {
                    SnapshotError::require_link(value(item.key.read(self.integers)))?;
                    if let Some(v) = item.value.map(|v| v.read(self.integers)) {
                        SnapshotError::require_link(value(v))?;
                    }
                    if self.kind(item.owner)?.is_weak()
                        && let Value::Symbol(id) = item.key.read(self.integers)
                    {
                        SnapshotError::require_link(weak_symbol(id))?;
                    }
                }
                Slot::Cleared(_) => {}
                Slot::Empty => return Err(SnapshotError::Invalid),
            }
        }
        Ok(())
    }

    /// Resolve a serialized collection link for the heap's owner check.
    pub fn snapshot_owner<C>(&self, id: CollectionId) -> Result<ObjectId, SnapshotError<E, C>> {
        self.owner(id).map_err(SnapshotError::link)
    }

    /// The same modes can be issued live and restored. Set keys alias
    /// values, and weak collections cannot be iterated.
    pub fn iterator(
        &self,
        id: CollectionId,
        mode: Mode,
    ) -> Result<(ObjectId, CollectionIterator), Fault<E>> {
        let table = self.table(id)?;
        if !table.kind.can_iterate(mode) {
            return Err(Fault::InvalidState);
        }
        Ok((table.owner, CollectionIterator::new(id, mode)))
    }

    /// Resolve a serialized cursor only if its position and mode belong
    /// to the referenced table.
    pub fn snapshot_iterator_owner<C>(
        &self,
        iter: CollectionIterator,
    ) -> Result<ObjectId, SnapshotError<E, C>> {
        let table = self.table(iter.collection).map_err(SnapshotError::link)?;
        if !table.kind.can_iterate(iter.mode) {
            return Err(SnapshotError::Invalid);
        }
        if let Cursor::After(index) = iter.cursor {
            let owner = match self.slot(index.get()).map_err(SnapshotError::link)? {
                Slot::Item(item) => item.owner,
                Slot::Cleared(id) => id,
                Slot::Table(_) | Slot::Empty => return Err(SnapshotError::Invalid),
            };
            if owner != iter.collection {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(table.owner)
    }

    /// A missing or misplaced resident record makes the snapshot invalid.
    fn snapshot_slot<C>(&self, index: u32) -> Result<Slot, SnapshotError<E, C>> {
        match self.slot(index) {
            Ok(slot) => Ok(slot),
            Err(Fault::InvalidState) => Err(SnapshotError::Invalid),
            Err(fault) => Err(SnapshotError::Fault(fault)),
        }
    }

    fn slot<F>(&self, index: u32) -> Result<Slot, Fault<F>> {
        let position = offset(index)?;
        if position >= self.used {
            return Err(Fault::InvalidState);
        }
        let slots = self.buffer.read()?;
        let slot = self
            .rows
            .read(slots.get(position).ok_or(Fault::Capacity)?, position)?;
        if matches!(slot, Slot::Table(t) if t.id.0 != index) {
            return Err(Fault::InvalidState);
        }
        Ok(slot)
    }

    fn slots_mut(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<&mut [CollectionSlot], Fault<E>> {
        self.buffer
            .write_funded(cancel, budget)?
            .get_mut(..self.used)
            .ok_or(Fault::Capacity)
    }

    /// Clear retains historical items for cursors. The same owner and key can
    /// recur, so admit the current header and live item from one writable view.
    fn occupied_mut(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        index: NonZeroU32,
        key: Value,
    ) -> Result<LiveEntry<'_>, Fault<E>> {
        let rows = self.rows;
        let integers = self.integers;
        let [table, item] = self
            .slots_mut(cancel, budget)?
            .get_disjoint_mut([offset(id.0)?, offset(index.get())?])
            .map_err(|_| Fault::InvalidState)?;
        let table = rows.write(table, id.0)?.table_mut(id)?;
        let item = rows.write(item, index.get())?.item_mut(id)?;
        if table.first.is_none_or(|first| index < first)
            || table.last.is_none_or(|last| index > last)
            || item.value.is_none()
            || !key.same_value_zero(item.key.read(integers))
        {
            return Err(Fault::InvalidState);
        }
        Ok(LiveEntry {
            size: &mut table.size,
            value: &mut item.value,
        })
    }

    fn table<F>(&self, id: CollectionId) -> Result<Table, Fault<F>> {
        let Slot::Table(table) = self.slot(id.0)? else {
            return Err(Fault::InvalidState);
        };
        Ok(table)
    }

    fn item<T>(&self, id: CollectionId, index: NonZeroU32) -> Result<Item, Fault<T>> {
        let Slot::Item(item) = self.slot(index.get())? else {
            return Err(Fault::InvalidState);
        };
        if item.owner != id {
            return Err(Fault::InvalidState);
        }
        Ok(item)
    }

    /// Running a guest charges fuel for each table and entry visited.
    /// Snapshot reconstruction instead charges the decoder's traversal meter.
    fn lookup(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
    ) -> Result<Search, Fault<E>> {
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        self.search(&self.table(id)?, key, || {
            budget.spend(cancel, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    fn entry<'a>(
        &'a mut self,
        cancel: &impl Cancellation,
        budget: &'a mut Budget,
        id: CollectionId,
        key: Value,
    ) -> Result<EntryEdit<'a, B, E>, Fault<E>> {
        self.buffer.check_payer(budget)?;
        let entry = self.search_entry(id, key, || {
            budget.spend(cancel, Resource::Fuel, 1).map_err(Stop::fault)
        })?;
        // The final item (or an empty header) has no following charge.
        // Observe its loan before reserving or opening a writable view.
        budget.poll(cancel).map_err(Stop::fault)?;
        Ok(EntryEdit { entry, budget })
    }

    fn search_entry<F, T>(
        &mut self,
        id: CollectionId,
        key: Value,
        mut charge: impl FnMut() -> Result<(), F>,
    ) -> Result<Entry<'_, B, E>, F>
    where
        F: From<Fault<T>>,
    {
        charge()?;
        let table = self.table(id)?;
        let found = self.search(&table, key, charge)?;
        if table.kind.is_weak() && !matches!(key, Value::Symbol(_) | Value::Object(_)) {
            return Err(Fault::InvalidState.into());
        }
        Ok(match found {
            Search::Occupied { index, .. } => Entry::Occupied(Occupied {
                tables: self,
                key,
                id,
                kind: table.kind,
                index,
            }),
            Search::Vacant { parent, branches } => Entry::Vacant(Vacant {
                tables: self,
                table,
                key: canonical_key(key),
                parent,
                branches,
            }),
        })
    }

    fn search<F, T>(
        &self,
        table: &Table,
        key: Value,
        mut charge: impl FnMut() -> Result<(), F>,
    ) -> Result<Search, F>
    where
        F: From<Fault<T>>,
    {
        let id = table.id;
        let mut index = table.root;
        let mut parent = None;
        let mut path = path(key);
        // Three type bits and 64 payload bits distinguish all SameValueZero
        // classes. Each descent consumes one bit, so depth never exceeds 67.
        for _ in 0..=67 {
            let Some(i) = index else {
                return Ok(Search::Vacant {
                    parent,
                    branches: Branches::default(),
                });
            };
            charge()?;
            let item = self.item(id, i)?;
            if key.same_value_zero(item.key.read(self.integers)) {
                return Ok(match item.value.map(|v| v.read(self.integers)) {
                    Some(value) => Search::Occupied { index: i, value },
                    None => Search::Vacant {
                        parent,
                        branches: item.branches,
                    },
                });
            }
            let right = path & 1 != 0;
            parent = Some((i, right));
            index = if right {
                item.branches.right
            } else {
                item.branches.left
            };
            path >>= 1;
        }
        Err(Fault::InvalidState.into())
    }
}

impl<B, E> Default for KeyedTables<B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    fn default() -> Self {
        Self::new()
    }
}

/// Restore the original extent on refusal or unwind. Once any resident
/// row changes, the old layout cannot be recovered. Withhold its key until
/// the entire rebuild succeeds so no reader can observe a partial map.
struct Rebuild<'a, B, E> {
    integers: IntegerBank,
    tables: &'a mut KeyedTables<B, E>,
    rows: Rows,
    count: usize,
}

impl<B, E> Drop for Rebuild<'_, B, E> {
    fn drop(&mut self) {
        self.tables.integers = self.integers;
        self.tables.rows = self.rows;
        self.tables.used = self.count;
    }
}

/// Borrow the links until the same walk has assigned all dense indices.
pub struct CollectionTrace<'a, B, E> {
    tables: &'a mut KeyedTables<B, E>,
    key: jillclimb_gc::TraceKey,
}

impl<B, E> CollectionTrace<'_, B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        self.key.visit(id, gc, |gc| self.tables.gc_visit(id, gc))
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.tables.gc_compact(gc, budget)
    }
}

/// Admission selects the store and both values before growth can suspend.
#[must_use]
pub struct Insertion<'a, B, E> {
    tables: &'a mut KeyedTables<B, E>,
    id: CollectionId,
    key: Value,
    value: Value,
}

impl<B, E> Insertion<'_, B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    pub fn reserved(self, cancel: &impl Cancellation, budget: &mut Budget) -> Result<(), Fault<E>> {
        let Self {
            tables,
            id,
            key,
            value,
        } = self;
        if tables.kind(id)?.is_weak() {
            return Err(Fault::InvalidState);
        }
        tables.entry(cancel, budget, id, key)?.put(cancel, value)
    }

    pub async fn put<H>(self, host: &H, budget: &mut Budget) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        let Self {
            tables,
            id,
            key,
            value,
        } = self;
        let mut edit = tables.entry(host, budget, id, key)?;
        if let Entry::Vacant(slot) = &mut edit.entry {
            pin!(slot.reserve(host, edit.budget)).await?;
        }
        edit.put(host, value)
    }
}

/// Roll back with the heap batch even if a host view or cancellation poll
/// unwinds. Retire the staged rows without consulting the host again.
struct Suffix<'a, B, E> {
    previous: Option<Owners>,
    start: usize,
    tables: &'a mut KeyedTables<B, E>,
}

impl<B, E> Drop for Suffix<'_, B, E> {
    fn drop(&mut self) {
        if let Some(owners) = self.previous {
            self.tables.rows.rewind(&mut self.tables.used, self.start);
            self.tables.owners = owners;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollectionId(u32);

impl CollectionId {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = gc.index(Space::Collection, self.0)?;
        Ok(())
    }

    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u32("collection_id", self.0)
    }

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self(input.named_u32("collection_id")?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Map,
    Set,
    WeakMap,
    WeakSet,
}

impl Kind {
    pub const fn is_set(self) -> bool {
        matches!(self, Self::Set | Self::WeakSet)
    }
    pub const fn is_weak(self) -> bool {
        matches!(self, Self::WeakMap | Self::WeakSet)
    }
    const fn can_iterate(self, mode: Mode) -> bool {
        match self {
            Self::Map => true,
            Self::Set => !matches!(mode, Mode::Keys),
            Self::WeakMap | Self::WeakSet => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollectionIterator {
    collection: CollectionId,
    mode: Mode,
    cursor: Cursor,
}

impl CollectionIterator {
    const fn new(collection: CollectionId, mode: Mode) -> Self {
        Self {
            collection,
            mode,
            cursor: Cursor::Start,
        }
    }
    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.begin("collection_iterator")?;
        self.collection.write_snapshot(out)?;
        out.named_u8(
            "iteration_mode",
            match self.mode {
                Mode::Keys => 0,
                Mode::Values => 1,
                Mode::Entries => 2,
            },
        )?;
        match self.cursor {
            Cursor::Start => out.named_u8("collection_cursor", 0),
            Cursor::Done => out.named_u8("collection_cursor", 1),
            Cursor::After(index) => {
                out.named_u8("collection_cursor", 2)?;
                out.named_u32("after_index", index.get())
            }
        }?;
        out.end()
    }

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("collection_iterator")?;
        let collection = CollectionId::read_snapshot(input)?;
        let mode = match input.named_u8("iteration_mode")? {
            0 => Mode::Keys,
            1 => Mode::Values,
            2 => Mode::Entries,
            _ => return Err(SnapshotError::Invalid),
        };
        let cursor = match input.named_u8("collection_cursor")? {
            0 => Cursor::Start,
            1 => Cursor::Done,
            2 => Cursor::After(
                NonZeroU32::new(input.named_u32("after_index")?).ok_or(SnapshotError::Invalid)?,
            ),
            _ => return Err(SnapshotError::Invalid),
        };
        input.end()?;
        Ok(Self {
            collection,
            mode,
            cursor,
        })
    }

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        // Both index lookups can stop. Never publish a relocated table
        // together with an old position if the second one fails.
        let mut relocated = *self;
        relocated.collection.gc(gc)?;
        if let Cursor::After(id) = &mut relocated.cursor {
            *id = NonZeroU32::new(gc.index(Space::Collection, id.get())?)
                .ok_or(Fault::InvalidState)?;
        }
        *self = relocated;
        Ok(())
    }

    pub const fn collection(self) -> CollectionId {
        self.collection
    }
    pub const fn mode(self) -> Mode {
        self.mode
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Keys,
    Values,
    Entries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cursor {
    Start,
    After(NonZeroU32),
    Done,
}

struct Growth {
    count: usize,
    old_bytes: usize,
}

#[derive(Clone, Copy, Default)]
enum Slot {
    #[default]
    Empty,
    Table(Table),
    Item(Item),
    Cleared(CollectionId),
}

impl Slot {
    const fn table_mut<E>(&mut self, id: CollectionId) -> Result<&mut Table, Fault<E>> {
        let Self::Table(table) = self else {
            return Err(Fault::InvalidState);
        };
        if table.id.0 != id.0 {
            return Err(Fault::InvalidState);
        }
        Ok(table)
    }

    fn item_mut<E>(&mut self, id: CollectionId) -> Result<&mut Item, Fault<E>> {
        let Self::Item(item) = self else {
            return Err(Fault::InvalidState);
        };
        if item.owner != id {
            return Err(Fault::InvalidState);
        }
        Ok(item)
    }
}

#[derive(Clone, Copy)]
struct Table {
    /// Header positions survive compaction and are reconstructed in stream order.
    id: CollectionId,
    owner: ObjectId,
    kind: Kind,
    size: u32,
    root: Option<NonZeroU32>,
    first: Option<NonZeroU32>,
    last: Option<NonZeroU32>,
}

impl Table {
    const fn new(id: CollectionId, owner: ObjectId, kind: Kind) -> Self {
        Self {
            id,
            owner,
            kind,
            size: 0,
            root: None,
            first: None,
            last: None,
        }
    }
}

#[derive(Clone, Copy)]
struct Item {
    owner: CollectionId,
    key: StoredValue,
    value: Option<StoredValue>,
    branches: Branches,
    next: Option<NonZeroU32>,
}

impl Item {
    /// Only a reachable table registers this edge. If its key is not
    /// marked yet, visiting the key later will enqueue the entry. Chains
    /// through other weak tables need no repeated scans or recursion.
    fn mark_weak(&self, id: NonZeroU32, gc: &mut Gc<'_>, integers: IntegerBank) -> GcResult {
        let key = match self.key.read(integers) {
            Value::Object(id) => id.index(),
            Value::Symbol(id) => id.index(),
            Value::Undefined
            | Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::BigInt(_) => return Err(Fault::InvalidState),
        };
        if gc.mapped(Space::Heap, key)?.is_some() {
            gc.index(Space::Collection, id.get())?;
            Ok(())
        } else {
            gc.attach(Space::Collection, id.get(), Space::Heap, key)
        }
    }

    fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        kind: Kind,
        integers: IntegerBank,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u8("kind", 5)?;
        out.named_u32("owner_id", self.owner.0)?;
        out.named_value("key", self.key.read(integers))?;
        out.named_flag("has_value", self.value.is_some())?;
        if let Some(value) = self.value
            && !kind.is_set()
        {
            out.named_value("value", value.read(integers))?;
        }
        Ok(())
    }
}

/// A four-byte aligned payload leaves room for the row without increasing
/// the billed slot size. Native number bytes preserve every floating-point bit.
#[derive(Clone, Copy)]
enum StoredValue {
    Undefined,
    Null,
    Boolean(bool),
    Number([u8; size_of::<f64>()]),
    Object(ObjectId),
    String(StringId),
    Symbol(SymbolId),
    BigInt(IntegerSlot),
}
impl StoredValue {
    fn store<E>(value: Value, integers: &mut IntegerBank) -> Result<Self, Fault<E>> {
        Ok(match value {
            Value::Undefined => Self::Undefined,
            Value::Null => Self::Null,
            Value::Boolean(v) => Self::Boolean(v),
            Value::Number(v) => Self::Number(v.to_ne_bytes()),
            Value::Object(v) => Self::Object(v),
            Value::String(v) => Self::String(v),
            Value::Symbol(v) => Self::Symbol(v),
            Value::BigInt(v) => Self::BigInt(integers.admit(v).ok_or(Fault::InvalidState)?),
        })
    }
    const fn read(self, integers: IntegerBank) -> Value {
        match self {
            Self::Undefined => Value::Undefined,
            Self::Null => Value::Null,
            Self::Boolean(v) => Value::Boolean(v),
            Self::Number(v) => Value::Number(f64::from_ne_bytes(v)),
            Self::Object(v) => Value::Object(v),
            Self::String(v) => Value::String(v),
            Self::Symbol(v) => Value::Symbol(v),
            Self::BigInt(v) => Value::BigInt(integers.read(v)),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Branches {
    left: Option<NonZeroU32>,
    right: Option<NonZeroU32>,
}

impl Branches {
    const fn link(&mut self, right: bool) -> &mut Option<NonZeroU32> {
        if right {
            &mut self.right
        } else {
            &mut self.left
        }
    }
}

enum Search {
    Occupied {
        index: NonZeroU32,
        value: Value,
    },
    Vacant {
        parent: Option<(NonZeroU32, bool)>,
        branches: Branches,
    },
}

impl Search {
    const fn value(&self) -> Option<Value> {
        match self {
            Self::Occupied { value, .. } => Some(*value),
            Self::Vacant { .. } => None,
        }
    }
}

/// Keep the searched tree exclusively borrowed while its links are live,
/// including across a reservation that may relocate the underlying buffer.
enum Entry<'a, B, E> {
    Occupied(Occupied<'a, B, E>),
    Vacant(Vacant<'a, B, E>),
}

/// Carry the payer from the charged search through reservation and publication.
struct EntryEdit<'a, B, E> {
    entry: Entry<'a, B, E>,
    budget: &'a mut Budget,
}

impl<B, E> EntryEdit<'_, B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    fn put(self, cancel: &impl Cancellation, value: Value) -> Result<(), Fault<E>> {
        let Self { entry, budget } = self;
        match entry {
            Entry::Occupied(Occupied {
                tables,
                id,
                index,
                kind,
                key,
            }) => {
                if kind.is_set() {
                    return budget.poll(cancel).map_err(Stop::fault);
                }
                let mut integers = tables.integers;
                let value = StoredValue::store(value, &mut integers)?;
                let entry = tables.occupied_mut(cancel, budget, id, index, key)?;
                budget.poll(cancel).map_err(Stop::fault)?;
                *entry.value = Some(value);
                tables.integers = integers;
                Ok(())
            }
            Entry::Vacant(slot) => slot
                .append(cancel, budget, Some(value))
                .map_err(Fault::widen),
        }
    }
}

struct LiveEntry<'a> {
    size: &'a mut u32,
    value: &'a mut Option<StoredValue>,
}

struct Occupied<'a, B, E> {
    key: Value,
    tables: &'a mut KeyedTables<B, E>,
    id: CollectionId,
    kind: Kind,
    index: NonZeroU32,
}

struct Vacant<'a, B, E> {
    tables: &'a mut KeyedTables<B, E>,
    table: Table,
    key: Value,
    parent: Option<(NonZeroU32, bool)>,
    branches: Branches,
}

impl<B, E> Vacant<'_, B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    async fn reserve<H>(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        pin!(self.tables.reserve(host, budget, 1)).await
    }

    /// Replacing a deleted key moves it to the end of the list while
    /// inheriting its former children in the lookup tree.
    fn append(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        value: Option<Value>,
    ) -> Result<(), Fault<Infallible>> {
        let Self {
            tables,
            mut table,
            key,
            parent,
            branches,
        } = self;
        let index = NonZeroU32::try_from(u32::try_from(tables.used).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)?;
        let next = tables.used.checked_add(1).ok_or(Fault::Overflow)?;
        let id = table.id;
        let value = if table.kind.is_set() {
            value.map(|_| key)
        } else {
            value
        };
        if value.is_some() {
            table.size = table.size.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let slots = tables.buffer.write_funded(cancel, budget)?;
        let (used, spare) = slots
            .split_at_mut_checked(tables.used)
            .ok_or(Fault::Capacity)?;
        let slot = spare.first_mut().ok_or(Fault::Capacity)?;
        let place = tables.rows.placement(slot, tables.used)?;
        let head = offset(id.0)?;
        // Obtain every writable link before publishing the insertion.
        let (header, tail, parent) = match (table.last, parent) {
            (Some(last), Some((p, right))) if p != last => {
                let [h, t, b] = used
                    .get_disjoint_mut([head, offset(last.get())?, offset(p.get())?])
                    .map_err(|_| Fault::InvalidState)?;
                let item = tables.rows.write(b, p.get())?.item_mut(id)?;
                (
                    h,
                    Some(&mut tables.rows.write(t, last.get())?.item_mut(id)?.next),
                    Some(item.branches.link(right)),
                )
            }
            (Some(last), parent) => {
                let [h, t] = used
                    .get_disjoint_mut([head, offset(last.get())?])
                    .map_err(|_| Fault::InvalidState)?;
                let item = tables.rows.write(t, last.get())?.item_mut(id)?;
                let link = parent.map(|(_, right)| item.branches.link(right));
                (h, Some(&mut item.next), link)
            }
            (None, None) => (used.get_mut(head).ok_or(Fault::InvalidState)?, None, None),
            (None, Some(_)) => return Err(Fault::InvalidState),
        };
        let header = tables.rows.write(header, id.0)?.table_mut(id)?;
        let mut integers = tables.integers;
        let item = Item {
            owner: id,
            key: StoredValue::store(key, &mut integers)?,
            value: value
                .map(|v| StoredValue::store(v, &mut integers))
                .transpose()?,
            next: None,
            branches,
        };
        budget.poll(cancel).map_err(Stop::fault)?;
        place.install(Slot::Item(item));
        *tail.unwrap_or(&mut table.first) = Some(index);
        *parent.unwrap_or(&mut table.root) = Some(index);
        table.last = Some(index);
        *header = table;
        tables.integers = integers;
        tables.used = next;
        Ok(())
    }
}

fn offset<E>(n: u32) -> Result<usize, Fault<E>> {
    usize::try_from(n).map_err(|_| Fault::Overflow)
}

/// ECMA-262 `CanonicalizeKeyedCollectionKey`.
pub fn canonical_key(key: Value) -> Value {
    if key.same_value(Value::Number(-0.0)) {
        Value::Number(0.0)
    } else {
        key
    }
}

fn path(key: Value) -> u128 {
    let (tag, payload) = match canonical_key(key) {
        Value::Undefined => (0, 0),
        Value::Null => (1, 0),
        Value::Boolean(b) => (2, u64::from(b)),
        Value::Number(n) => {
            let n = if n.is_nan() { f64::NAN } else { n };
            (3, n.to_bits().reverse_bits())
        }
        Value::String(id) => (4, u64::from(id.index())),
        Value::Object(id) => (5, u64::from(id.index())),
        Value::Symbol(id) => (6, u64::from(id.index())),
        Value::BigInt(id) => (7, u64::from(id.index())),
    };
    (u128::from(payload) << 3) | tag
}
