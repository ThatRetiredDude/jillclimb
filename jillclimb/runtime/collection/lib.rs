//! ECMA-262 §24 keyed collections. A digital search tree indexes interned
//! keys. A separate forward list preserves insertion order for live cursors.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::marker::PhantomData;
use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Reservation, Resource, Stop};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, SymbolId, Value};

/// Supply exclusive storage for Map, Set and weak collection entries.
/// Both views must expose the same initialized slots. Initial contents are ignored.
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

/// Flat storage shared by the realm's collections. The heap owns objects,
/// interned strings and symbols. The integer store interns `BigInt` values.
// Strong entries pin insertion order for cursors. Weak entries have no
// cursors and the collector can relocate them beyond the last pinned slot.
pub struct KeyedTables<B, E> {
    buffer: Storage<B>,
    used: usize,
    error: PhantomData<fn() -> E>,
}

impl<B, E> KeyedTables<B, E>
where
    B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
{
    pub const fn new() -> Self {
        Self {
            buffer: Storage::empty(),
            used: 0,
            error: PhantomData,
        }
    }

    pub const fn gc_len(&self) -> GcResult<usize> {
        Ok(self.used)
    }

    /// Mark only the current list. A live iterator also marks the position
    /// it last visited, even when that entry has been deleted or cleared.
    pub fn gc_visit(&mut self, index: u32, gc: &mut Gc<'_>) -> GcResult {
        match self.slot(index)? {
            Slot::Table(table) => {
                gc.object(table.owner)?;
                let mut next = table.first;
                while let Some(id) = next {
                    gc.check()?;
                    let item = self.item(CollectionId(index), id)?;
                    if item.value.is_some() {
                        if table.kind.is_weak() {
                            item.mark_weak(id, gc)?;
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
            Slot::Item(item) => {
                let table = self.table(item.owner)?;
                if table.first.is_some_and(|first| index >= first.get()) {
                    gc.value(item.key)?;
                    if let Some(value) = item.value {
                        gc.value(value)?;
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
    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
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
                self.buffer
                    .write()?
                    .get_mut(index)
                    .ok_or(Fault::Capacity)?
                    .0 = Slot::Cleared(item.owner);
            }
        }
        self.used = 0;
        for index in 0..count {
            gc.check()?;
            let id = u32::try_from(index).map_err(|_| Fault::Overflow)?;
            if gc.mapped(Space::Collection, id)?.is_none() {
                continue;
            }
            let slot = self.buffer.read()?.get(index).ok_or(Fault::Capacity)?.0;
            let next = match slot {
                Slot::Table(table) => Slot::Table(Table::new(gc.object(table.owner)?, table.kind)),
                Slot::Cleared(mut owner) => {
                    owner.gc(gc)?;
                    Slot::Cleared(owner)
                }
                Slot::Item(mut item) => {
                    item.owner.gc(gc)?;
                    let key = gc.value(item.key)?;
                    let value = item.value.map(|v| gc.value(v)).transpose()?;
                    let found = self.search(item.owner, key, || gc.check())?;
                    self.append(|| gc.check(), item.owner, &found, key, value)?;
                    continue;
                }
                Slot::Empty => return Err(Fault::InvalidState),
            };
            self.buffer
                .write()?
                .get_mut(self.used)
                .ok_or(Fault::Capacity)?
                .0 = next;
            self.used = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if self.used == 0 {
            let bytes = core::mem::size_of_val(self.buffer.read()?);
            self.buffer = Storage::empty();
            budget.release(Resource::MemoryBytes, bytes)?;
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
            buffer: Storage::accepted(buffer, count),
            ..Self::new()
        };
        for index in 0..self.used {
            guard.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let slot = self.slot(u32::try_from(index).map_err(|_| Fault::Overflow)?)?;
            let retained = match slot {
                Slot::Table(t) if t.kind.is_weak() => Slot::Table(Table::new(t.owner, t.kind)),
                Slot::Item(item) if self.kind(item.owner)?.is_weak() => {
                    if index < pinned || item.value.is_some() {
                        let found = fresh.lookup(host, &mut guard, item.owner, item.key)?;
                        fresh
                            .append(
                                || guard.poll(host).map_err(Stop::fault),
                                item.owner,
                                &found,
                                item.key,
                                item.value,
                            )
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
            fresh
                .buffer
                .write()?
                .get_mut(index)
                .ok_or(Fault::Capacity)?
                .0 = retained;
            fresh.used = index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if fresh.used != count {
            return Err(Fault::InvalidState);
        }
        guard.poll(host).map_err(Stop::fault)?;
        *self = fresh;
        let retired = guard.release(Resource::MemoryBytes, old);
        guard.keep();
        retired?;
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
        let Some(Growth { count, old_bytes }) =
            self.growth(budget, additional).map_err(Fault::widen)?
        else {
            pin!(reserve_object(budget)).await?;
            return budget.poll(host).map_err(Stop::fault);
        };
        let (buffer, mut guard) = pin!(Self::request(host, budget, count)).await?;
        let mut slots = Storage::accepted(buffer, count);
        self.copy_entries(host, &mut guard, &mut slots)
            .map_err(Fault::widen)?;
        pin!(reserve_object(&mut guard)).await?;
        guard.poll(host).map_err(Stop::fault)?;
        // Retiring the old host buffer can itself trigger cancellation.
        // Both buffers stay charged through its drop.
        self.buffer = slots;
        let retired = guard.release(Resource::MemoryBytes, old_bytes);
        guard.keep();
        retired?;
        budget.poll(host).map_err(Stop::fault)
    }

    async fn request<'a, H>(
        host: &H,
        budget: &'a mut Budget,
        count: usize,
    ) -> Result<(B, Reservation<'a>), Fault<E>>
    where
        H: CollectionAccess<CollectionError = E, Tables: CollectionHost<CollectionBuffer = B>>,
    {
        pin!(budget.storage(host, count, || {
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
        let needed = self.used.checked_add(additional).ok_or(Fault::Overflow)?;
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
        slots: &mut Storage<B>,
    ) -> Result<(), Fault<Infallible>> {
        let source = self
            .buffer
            .read()?
            .get(..self.used)
            .ok_or(Fault::Capacity)?;
        jillclimb_heap_storage::copy(cancel, budget, source, slots.write()?)?;
        budget.poll(cancel).map_err(Stop::fault)
    }

    /// Publish an empty table after reserving one slot. Create its owner
    /// inside a heap batch, committing the batch only on success.
    pub fn create(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        kind: Kind,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<ObjectId, Fault<E>> {
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        let next = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        let id = CollectionId(u32::try_from(self.used).map_err(|_| Fault::Overflow)?);
        let slots = self.buffer.write()?;
        let slot = slots.get_mut(self.used).ok_or(Fault::Capacity)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let object = owner(id, budget)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        slot.0 = Slot::Table(Table::new(object, kind));
        self.used = next;
        Ok(object)
    }

    /// Copy an intrinsic Set without consulting guest methods. Reserve
    /// one header plus the source size and wrap the owner in a heap batch.
    /// Every link written by this operation belongs to the new suffix.
    pub fn copy_set(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        source: CollectionId,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        if self.kind(source)? != Kind::Set {
            return Err(Fault::InvalidState);
        }
        self.initialize(
            cancel,
            budget,
            Kind::Set,
            owner,
            |tables, budget, target| {
                let mut iter = CollectionIterator::new(source, Mode::Values);
                while let Some((key, value)) = tables.next(cancel, budget, &mut iter)? {
                    tables.set_reserved(cancel, budget, target, key, value)?;
                }
                Ok(())
            },
        )
    }

    /// Atomically install a new Map and its first entry. Reserve two table
    /// slots and stage the value and owner together in a single heap batch.
    pub fn map_entry(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        key: Value,
        value: Value,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        self.initialize(
            cancel,
            budget,
            Kind::Map,
            owner,
            |tables, budget, target| tables.set_reserved(cancel, budget, target, key, value),
        )
    }

    /// Only write links into the new suffix so rollback leaves earlier
    /// tables, their cursors, and all published owners untouched.
    fn initialize(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        kind: Kind,
        owner: impl FnOnce(CollectionId, &mut Budget) -> Result<ObjectId, Fault<E>>,
        fill: impl FnOnce(&mut Self, &mut Budget, CollectionId) -> Result<(), Fault<E>>,
    ) -> Result<CollectionId, Fault<E>> {
        let start = self.used;
        let target = CollectionId(u32::try_from(start).map_err(|_| Fault::Overflow)?);
        self.create(cancel, budget, kind, owner)?;
        if let Err(fault) =
            fill(self, budget, target).and_then(|()| budget.poll(cancel).map_err(Stop::fault))
        {
            self.used = start;
            return Err(fault);
        }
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
        if self.kind(id)?.is_weak() {
            return Err(Fault::InvalidState);
        }
        let found = self.lookup(cancel, budget, id, key)?;
        self.put(cancel, budget, id, &found, key, value)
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

    /// Weak keys must already have passed `CanBeHeldWeakly` in the realm.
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
        let found = self.lookup(host, budget, id, key)?;
        if self.kind(id)?.is_weak() && !matches!(key, Value::Symbol(_) | Value::Object(_)) {
            return Err(Fault::InvalidState);
        }
        if found.value().is_none() {
            pin!(self.reserve(host, budget, 1)).await?;
        }
        self.put(host, budget, id, &found, key, value)
    }

    pub fn delete(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        key: Value,
    ) -> Result<bool, Fault<E>> {
        let found = self.lookup(cancel, budget, id, key)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let Some((index, item)) = found.item else {
            return Ok(false);
        };
        if item.value.is_none() {
            return Ok(false);
        }
        let [table, item] = self
            .slots_mut()?
            .get_disjoint_mut([offset(id.0)?, offset(index.get())?])
            .map_err(|_| Fault::InvalidState)?;
        let table = table.table_mut()?;
        let item = item.item_mut(id)?;
        budget.poll(cancel).map_err(Stop::fault)?;
        table.size = table.size.checked_sub(1).ok_or(Fault::InvalidState)?;
        item.value = None;
        Ok(true)
    }

    pub fn clear(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
    ) -> Result<(), Fault<E>> {
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        let slot = self
            .slots_mut()?
            .get_mut(offset(id.0)?)
            .ok_or(Fault::InvalidState)?;
        let table = slot.table_mut()?;
        if table.kind.is_weak() {
            return Err(Fault::InvalidState);
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        *table = Table::new(table.owner, table.kind);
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
        if table.kind.is_weak() {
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
                    table.first
                }
            }
        };
        while let Some(index) = next {
            budget
                .spend(cancel, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let item = self.item(id, index)?;
            if let Some(value) = item.value {
                budget.poll(cancel).map_err(Stop::fault)?;
                iter.cursor = Cursor::After(index);
                return Ok(Some((item.key, value)));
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
        let capacity = self.buffer.read()?.len();
        out.begin("collections")?;
        out.named_size("used", self.used)?;
        out.named_size("capacity", capacity)?;
        for position in 0..self.used {
            let index = u32::try_from(position).map_err(|_| Fault::Overflow)?;
            out.begin("collection_slot")?;
            let cleared = match self.slot(index)? {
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
                        item.write_snapshot(out, table.kind)?;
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
    ) -> Result<Self, SnapshotError<E, R::Error>>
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
            return Ok(Self::new());
        }
        let (slots, mut guard) = pin!(Self::request(host, budget, capacity)).await?;
        let mut result = Self {
            buffer: Storage::accepted(slots, capacity),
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
        Ok(result)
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
                Slot::Table(Table::new(ObjectId::new(owner), kind))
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
                    let found = self.search(id, key, || input.check())?;
                    if found.value().is_some() {
                        return Err(SnapshotError::Invalid);
                    }
                    self.append(
                        || budget.poll(cancel).map_err(Stop::fault),
                        id,
                        &found,
                        key,
                        value,
                    )
                    .map_err(Fault::widen)?;
                    return Ok(());
                }
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let slots = self.buffer.write()?;
        slots.get_mut(self.used).ok_or(Fault::Capacity)?.0 = record;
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
            match self.slot(index)? {
                Slot::Table(t) => {
                    SnapshotError::require_link(owner(t.owner, CollectionId(index)))?;
                }
                Slot::Item(item) => {
                    SnapshotError::require_link(value(item.key))?;
                    if let Some(v) = item.value {
                        SnapshotError::require_link(value(v))?;
                    }
                    if self.kind(item.owner)?.is_weak()
                        && let Value::Symbol(id) = item.key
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

    /// Resolve a serialized cursor only if its position and mode belong
    /// to the referenced table.
    pub fn snapshot_iterator_owner<C>(
        &self,
        iter: CollectionIterator,
    ) -> Result<ObjectId, SnapshotError<E, C>> {
        let table = self.table(iter.collection).map_err(SnapshotError::link)?;
        if table.kind.is_weak() || table.kind.is_set() && iter.mode == Mode::Keys {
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

    fn slot<F>(&self, index: u32) -> Result<Slot, Fault<F>> {
        let index = offset(index)?;
        if index >= self.used {
            return Err(Fault::InvalidState);
        }
        let slots = self.buffer.read()?;
        Ok(slots.get(index).ok_or(Fault::Capacity)?.0)
    }

    fn slots_mut(&mut self) -> Result<&mut [CollectionSlot], Fault<E>> {
        self.buffer
            .write()?
            .get_mut(..self.used)
            .ok_or(Fault::Capacity)
    }

    fn table<F>(&self, id: CollectionId) -> Result<Table, Fault<F>> {
        let Slot::Table(table) = self.slot(id.0)? else {
            return Err(Fault::InvalidState);
        };
        Ok(table)
    }

    fn item<F>(&self, id: CollectionId, index: NonZeroU32) -> Result<Item, Fault<F>> {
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
        self.search(id, key, || {
            budget.spend(cancel, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    fn search<F, T>(
        &self,
        id: CollectionId,
        key: Value,
        mut charge: impl FnMut() -> Result<(), F>,
    ) -> Result<Search, F>
    where
        F: From<Fault<T>>,
    {
        charge()?;
        let mut index = self.table(id)?.root;
        let mut parent = None;
        let mut path = path(key);
        // Three type bits and 64 payload bits distinguish all SameValueZero
        // classes. Each descent consumes one bit, so depth never exceeds 67.
        for _ in 0..=67 {
            let Some(i) = index else {
                return Ok(Search { parent, item: None });
            };
            charge()?;
            let item = self.item(id, i)?;
            if key.same_value_zero(item.key) {
                return Ok(Search {
                    parent,
                    item: Some((i, item)),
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

    fn put(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        id: CollectionId,
        found: &Search,
        key: Value,
        value: Value,
    ) -> Result<(), Fault<E>> {
        let key = canonical_key(key);
        let is_set = self.kind(id)?.is_set();
        let value = if is_set { key } else { value };
        if let Some((index, item)) = found.item
            && item.value.is_some()
        {
            if is_set {
                return budget.poll(cancel).map_err(Stop::fault);
            }
            let entry = self
                .slots_mut()?
                .get_mut(offset(index.get())?)
                .ok_or(Fault::InvalidState)?
                .item_mut(id)?;
            budget.poll(cancel).map_err(Stop::fault)?;
            entry.value = Some(value);
            return Ok(());
        }
        self.append(
            || budget.poll(cancel).map_err(Stop::fault),
            id,
            found,
            key,
            Some(value),
        )
        .map_err(Fault::widen)
    }

    /// Replacing a deleted key moves it to the end of the list while
    /// inheriting its former children in the lookup tree.
    fn append(
        &mut self,
        check: impl FnOnce() -> Result<(), Fault<Infallible>>,
        id: CollectionId,
        found: &Search,
        key: Value,
        value: Option<Value>,
    ) -> Result<(), Fault<Infallible>> {
        let index = NonZeroU32::try_from(u32::try_from(self.used).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)?;
        let next = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        let mut table = self.table(id)?;
        if value.is_some() {
            table.size = table.size.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let slots = self.buffer.write()?;
        let (used, spare) = slots
            .split_at_mut_checked(self.used)
            .ok_or(Fault::Capacity)?;
        let slot = spare.first_mut().ok_or(Fault::Capacity)?;
        let head = offset(id.0)?;
        // Obtain every writable link before publishing the insertion.
        let (header, tail, parent) = match (table.last, found.parent) {
            (Some(last), Some((p, right))) if p != last => {
                let [h, t, b] = used
                    .get_disjoint_mut([head, offset(last.get())?, offset(p.get())?])
                    .map_err(|_| Fault::InvalidState)?;
                let item = b.item_mut(id)?;
                (
                    h,
                    Some(&mut t.item_mut(id)?.next),
                    Some(item.branches.link(right)),
                )
            }
            (Some(last), parent) => {
                let [h, t] = used
                    .get_disjoint_mut([head, offset(last.get())?])
                    .map_err(|_| Fault::InvalidState)?;
                let item = t.item_mut(id)?;
                let link = parent.map(|(_, right)| item.branches.link(right));
                (h, Some(&mut item.next), link)
            }
            (None, None) => (used.get_mut(head).ok_or(Fault::InvalidState)?, None, None),
            (None, Some(_)) => return Err(Fault::InvalidState),
        };
        let header = header.table_mut()?;
        let item = Item {
            owner: id,
            key,
            value,
            next: None,
            branches: found
                .item
                .map_or_else(Branches::default, |(_, item)| item.branches),
        };
        check()?;
        slot.0 = Slot::Item(item);
        *tail.unwrap_or(&mut table.first) = Some(index);
        *parent.unwrap_or(&mut table.root) = Some(index);
        table.last = Some(index);
        *header = table;
        self.used = next;
        Ok(())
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollectionIterator {
    collection: CollectionId,
    mode: Mode,
    cursor: Cursor,
}

impl CollectionIterator {
    pub const fn new(collection: CollectionId, mode: Mode) -> Self {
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
        self.collection.gc(gc)?;
        if let Cursor::After(id) = &mut self.cursor {
            *id = NonZeroU32::new(gc.index(Space::Collection, id.get())?)
                .ok_or(Fault::InvalidState)?;
        }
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

#[derive(Clone, Copy, Default)]
pub struct CollectionSlot(Slot);

impl CollectionSlot {
    const fn table_mut<E>(&mut self) -> Result<&mut Table, Fault<E>> {
        let Slot::Table(table) = &mut self.0 else {
            return Err(Fault::InvalidState);
        };
        Ok(table)
    }
    fn item_mut<E>(&mut self, id: CollectionId) -> Result<&mut Item, Fault<E>> {
        let Slot::Item(item) = &mut self.0 else {
            return Err(Fault::InvalidState);
        };
        if item.owner != id {
            return Err(Fault::InvalidState);
        }
        Ok(item)
    }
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

#[derive(Clone, Copy)]
struct Table {
    owner: ObjectId,
    kind: Kind,
    size: u32,
    root: Option<NonZeroU32>,
    first: Option<NonZeroU32>,
    last: Option<NonZeroU32>,
}

impl Table {
    const fn new(owner: ObjectId, kind: Kind) -> Self {
        Self {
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
    key: Value,
    value: Option<Value>,
    branches: Branches,
    next: Option<NonZeroU32>,
}

impl Item {
    /// Only a reachable table registers this edge. If its key is not
    /// marked yet, visiting the key later will enqueue the entry. Chains
    /// through other weak tables need no repeated scans or recursion.
    fn mark_weak(&self, id: NonZeroU32, gc: &mut Gc<'_>) -> GcResult {
        let key = match self.key {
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
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u8("kind", 5)?;
        out.named_u32("owner_id", self.owner.0)?;
        out.named_value("key", self.key)?;
        out.named_flag("has_value", self.value.is_some())?;
        if let Some(value) = self.value
            && !kind.is_set()
        {
            out.named_value("value", value)?;
        }
        Ok(())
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

struct Search {
    parent: Option<(NonZeroU32, bool)>,
    item: Option<(NonZeroU32, Item)>,
}

impl Search {
    fn value(&self) -> Option<Value> {
        self.item?.1.value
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
