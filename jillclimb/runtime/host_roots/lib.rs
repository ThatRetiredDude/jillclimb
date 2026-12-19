//! Owned references to movable guest values. A separate lock permits dropping
//! and cloning while execution has leased the guest stores.
#![no_std]

use core::convert::Infallible;
use core::fmt;

use jillclimb_gc::Gc;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_realm_lease::Lock;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::Value;

/// Synchronous local storage only. The interpreter checks the allocation
/// peak and releases the lock before asking for storage.
pub trait RootHost: Host {
    type Lock<T: Send>: Lock<T> + Send + Sync;
    type RootSlots: AsMut<[RootSlot]> + Send;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>>;
}

/// A callback may keep a borrowed argument past its return. The VM accounts
/// for any increase in root storage before applying the callback's response.
pub trait Retain<E>: Sync {
    fn resolve(&self, id: HandleId) -> Result<Value, Fault<E>>;
    fn release(&self, id: HandleId) -> Result<(), Fault<E>>;
    fn retain(&self, value: Value, room: usize) -> Result<(OwnedValue<'_>, usize), Fault<E>>;
}

trait Owner: Sync {
    fn change(&self, id: HandleId, op: Op) -> Result<Value, Fault<Infallible>>;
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

pub struct OwnedValue<'r> {
    owner: &'r dyn Owner,
    id: HandleId,
}

impl OwnedValue<'_> {
    pub const fn id(&self) -> HandleId {
        self.id
    }

    /// A temporary slot. Read it again after any execution or snapshot.
    pub fn get(&self) -> Result<Value, Fault<Infallible>> {
        self.owner.change(self.id, Op::Read)
    }

    /// No allocation. Refuse to wrap even if a client leaks handles.
    pub fn try_clone(&self) -> Result<Self, Fault<Infallible>> {
        self.owner.change(self.id, Op::Clone)?;
        Ok(Self {
            owner: self.owner,
            id: self.id,
        })
    }

    /// Transfer ownership to the realm, e.g. when the host stores the
    /// realm and cannot also store a borrow of it. Claim by ID to release.
    pub fn persist(self) -> Result<HandleId, Fault<Infallible>> {
        self.owner.change(self.id, Op::Persist)?;
        Ok(core::mem::ManuallyDrop::new(self).id)
    }
}

impl fmt::Debug for OwnedValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OwnedValue { .. }")
    }
}

impl PartialEq for OwnedValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::addr_eq(self.owner, other.owner) && self.id == other.id
    }
}
impl Eq for OwnedValue<'_> {}

impl Drop for OwnedValue<'_> {
    fn drop(&mut self) {
        // A faulty host view cannot authorize reclaiming this root.
        drop(self.owner.change(self.id, Op::Drop));
    }
}

pub struct Roots<'h, H: RootHost> {
    host: &'h H,
    table: H::Lock<Table<H::RootSlots>>,
}

impl<'h, H: RootHost> Roots<'h, H> {
    pub fn new(host: &'h H) -> Self {
        Self {
            host,
            table: H::Lock::occupied(Table {
                slots: None,
                capacity: 0,
                len: 0,
                next: 0,
                restored: 0,
                legacy_slots: 0,
            }),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.table.with(|t| t.len == 0)
    }

    pub fn local(&self, value: &OwnedValue<'_>) -> Result<Value, Fault<Infallible>> {
        if !core::ptr::addr_eq(self, value.owner) {
            return Err(Fault::InvalidState);
        }
        value.get()
    }

    pub fn claim(&self, id: HandleId, restored: bool) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        self.change(id, if restored { Op::Restore } else { Op::Claim })?;
        Ok(OwnedValue { owner: self, id })
    }

    pub fn restore_legacy(&self, slots: u32) {
        self.table.with(|t| t.legacy_slots = slots);
    }

    pub fn legacy(&self, id: jillclimb_value::ObjectId) -> bool {
        self.table.with(|t| id.index() < t.legacy_slots)
    }

    /// Fix the root set under the lock. A concurrent last drop after this
    /// point takes effect on the next trace. Never poll the host or write a
    /// snapshot while holding the lock.
    pub fn trace(&self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        let len = self.table.with(|t| {
            if gc.marking() {
                t.pack()?;
            } else {
                t.legacy_slots = 0;
            }
            Ok::<_, Fault<Infallible>>(t.len)
        })?;
        for i in 0..len {
            gc.check()?;
            let old = self.table.with(|t| t.at(i).map(|slot| slot.value))?;
            let new = gc.value(old)?;
            if !gc.marking() {
                self.table.with(|t| t.at(i).map(|slot| slot.value = new))?;
            }
        }
        Ok(())
    }

    pub fn write<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let (next, cap, len) = self.table.with(|t| (t.next, t.capacity, t.len));
        out.begin("host_roots")?;
        out.named_u64("next_id", next)?;
        out.named_size("capacity", cap)?;
        out.named_size("count", len)?;
        for i in 0..len {
            let slot = self
                .table
                .with(|t| t.at(i).copied())
                .map_err(Fault::widen)?;
            out.begin("root")?;
            out.named_u64("id", slot.id)?;
            // Clones in the source process share one reclaimable root on
            // restore. Each explicit transfer still needs its own claim.
            let claims = slot
                .pending
                .checked_add(usize::from(slot.refs != 0))
                .ok_or(Fault::Overflow)?;
            out.named_size("claims", claims.max(1))?;
            out.named_value("value", slot.value)?;
            out.end()?;
        }
        out.end()
    }

    pub fn restore<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        budget: &mut Budget,
        valid: impl Fn(Value) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("host_roots")?;
        let next = input.named_u64("next_id")?;
        let capacity = input.named_size("capacity")?;
        let len = input.named_size("count")?;
        if len > capacity {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(len.checked_mul(17).ok_or(Fault::Overflow)?)?;
        input.require_store::<RootSlot>(budget, capacity)?;
        let bytes = capacity
            .checked_mul(size_of::<RootSlot>())
            .ok_or(Fault::Overflow)?;
        let guard = budget.reserve(self.host, Resource::MemoryBytes, bytes)?;
        let mut table = Table {
            slots: None,
            capacity,
            len,
            next,
            restored: next,
            legacy_slots: 0,
        };
        if capacity != 0 {
            table.slots = Some(self.host.root_slots(capacity)?);
        }
        let mut previous = None;
        for slot in table.live().map_err(Fault::widen)? {
            input.begin("root")?;
            let id = input.named_u64("id")?;
            if id >= next || previous.is_some_and(|prev| id <= prev) {
                return Err(SnapshotError::Invalid);
            }
            let pending = input.named_size("claims")?;
            if pending == 0 {
                return Err(SnapshotError::Invalid);
            }
            let value = input.named_value("value")?;
            input.end()?;
            valid(value).map_err(SnapshotError::link)?;
            *slot = RootSlot {
                id,
                value,
                refs: 0,
                pending,
            };
            previous = Some(id);
        }
        input.end()?;
        self.table.with(|t| *t = table);
        guard.keep();
        Ok(())
    }
}

impl<H: RootHost> Retain<H::Error> for Roots<'_, H> {
    fn resolve(&self, id: HandleId) -> Result<Value, Fault<H::Error>> {
        self.change(id, Op::Read).map_err(Fault::widen)
    }
    fn release(&self, id: HandleId) -> Result<(), Fault<H::Error>> {
        self.change(id, Op::Release).map_err(Fault::widen)?;
        Ok(())
    }
    fn retain(
        &self,
        value: Value,
        room: usize,
    ) -> Result<(OwnedValue<'_>, usize), Fault<H::Error>> {
        let (existing, cap) = self
            .table
            .with(|t| {
                for slot in t.live()? {
                    if slot.live() && slot.value.same_value(value) {
                        slot.acquire()?;
                        return Ok((Some(slot.id), 0));
                    }
                }
                if t.next == u64::MAX {
                    return Err(Fault::Overflow);
                }
                if t.len == t.capacity {
                    t.pack()?;
                }
                if t.len < t.capacity {
                    return Ok((Some(t.insert(value)?), 0));
                }
                Ok::<_, Fault<Infallible>>((None, t.capacity))
            })
            .map_err(Fault::widen)?;
        if let Some(id) = existing {
            return Ok((
                OwnedValue {
                    owner: self,
                    id: HandleId(id),
                },
                0,
            ));
        }
        let minimum = cap.checked_add(1).ok_or(Fault::Overflow)?;
        let maximum = room
            .checked_div(size_of::<RootSlot>())
            .ok_or(Fault::Overflow)?;
        if minimum > maximum {
            return Err(Fault::Exhausted(Resource::MemoryBytes));
        }
        let capacity = cap.saturating_mul(2).max(minimum).min(maximum);
        let delta = capacity
            .checked_sub(cap)
            .and_then(|n| n.checked_mul(size_of::<RootSlot>()))
            .ok_or(Fault::Overflow)?;
        let mut fresh = self.host.root_slots(capacity)?;
        if fresh.as_mut().len() != capacity {
            return Err(Fault::Capacity);
        }
        let (id, retired) = self
            .table
            .with(|t| {
                if t.capacity != cap {
                    return Err(Fault::InvalidState);
                }
                let entries = t.live()?;
                fresh
                    .as_mut()
                    .get_mut(..entries.len())
                    .ok_or(Fault::Capacity)?
                    .copy_from_slice(entries);
                let retired = t.slots.replace(fresh);
                t.capacity = capacity;
                Ok((t.insert(value)?, retired))
            })
            .map_err(Fault::widen)?;
        drop(retired);
        Ok((
            OwnedValue {
                owner: self,
                id: HandleId(id),
            },
            delta,
        ))
    }
}

impl<H: RootHost> Owner for Roots<'_, H> {
    fn change(&self, id: HandleId, op: Op) -> Result<Value, Fault<Infallible>> {
        self.table.with(|t| {
            if matches!(op, Op::Restore) && id.0 >= t.restored {
                return Err(Fault::InvalidState);
            }
            let live = t.live()?;
            let i = live
                .binary_search_by_key(&id.0, |s| s.id)
                .map_err(|_| Fault::InvalidState)?;
            let slot = live.get_mut(i).ok_or(Fault::Capacity)?;
            if !slot.live() {
                return Err(Fault::InvalidState);
            }
            match op {
                Op::Read => {}
                Op::Clone => slot.acquire()?,
                Op::Drop => slot.refs = slot.refs.checked_sub(1).ok_or(Fault::InvalidState)?,
                Op::Release => {
                    slot.pending = slot.pending.checked_sub(1).ok_or(Fault::InvalidState)?;
                }
                Op::Persist => {
                    let pending = slot.pending.checked_add(1).ok_or(Fault::Overflow)?;
                    slot.refs = slot.refs.checked_sub(1).ok_or(Fault::InvalidState)?;
                    slot.pending = pending;
                }
                Op::Claim | Op::Restore => {
                    if matches!(op, Op::Restore) && !matches!(slot.value, Value::Object(_)) {
                        return Err(Fault::InvalidState);
                    }
                    slot.acquire()?;
                    slot.pending = slot.pending.saturating_sub(1);
                }
            }
            Ok(slot.value)
        })
    }
}

enum Op {
    Read,
    Clone,
    Drop,
    Release,
    Persist,
    Claim,
    Restore,
}

struct Table<B> {
    slots: Option<B>,
    capacity: usize,
    len: usize,
    next: u64,
    restored: u64,
    legacy_slots: u32,
}

impl<B: AsMut<[RootSlot]>> Table<B> {
    fn live(&mut self) -> Result<&mut [RootSlot], Fault<Infallible>> {
        let slots = self.slots.as_mut().map_or(&mut [][..], AsMut::as_mut);
        if slots.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        slots.get_mut(..self.len).ok_or(Fault::Capacity)
    }
    fn at(&mut self, i: usize) -> Result<&mut RootSlot, Fault<Infallible>> {
        self.live()?.get_mut(i).ok_or(Fault::Capacity)
    }
    fn pack(&mut self) -> Result<(), Fault<Infallible>> {
        let slots = self.live()?;
        let mut n = 0usize;
        for i in 0..slots.len() {
            let slot = *slots.get(i).ok_or(Fault::Capacity)?;
            if slot.live() {
                *slots.get_mut(n).ok_or(Fault::Capacity)? = slot;
                n = n.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        self.len = n;
        Ok(())
    }
    fn insert(&mut self, value: Value) -> Result<u64, Fault<Infallible>> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or(Fault::Overflow)?;
        let i = self.len;
        self.len = i.checked_add(1).ok_or(Fault::Overflow)?;
        *self.at(i)? = RootSlot {
            id,
            value,
            refs: 1,
            pending: 0,
        };
        Ok(id)
    }
}

#[derive(Clone, Copy, Default)]
pub struct RootSlot {
    id: u64,
    value: Value,
    refs: usize,
    pending: usize,
}
impl RootSlot {
    const fn live(&self) -> bool {
        self.refs != 0 || self.pending != 0
    }
    fn acquire(&mut self) -> Result<(), Fault<Infallible>> {
        self.refs = self.refs.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }
}

pub const fn room(budget: &Budget) -> usize {
    let limit = match budget.policy().limit(Resource::MemoryBytes) {
        jillclimb_policy::Limit::Unlimited => usize::MAX,
        jillclimb_policy::Limit::Finite(n) => n,
    };
    limit.saturating_sub(budget.used(Resource::MemoryBytes))
}
