//! Owned references to movable guest values. A separate lock permits dropping
//! and cloning while execution has leased the guest stores.
#![no_std]

#[expect(
    clippy::inline_modules,
    reason = "seal root retention in this single-source crate"
)]
mod sealed {
    pub trait Sealed {}
}

use core::convert::Infallible;
use core::fmt;
use core::num::NonZeroUsize;
use core::sync::atomic::{AtomicU8, Ordering};

use jillclimb_gc::Gc;
use jillclimb_integer_id::{IntegerBank, IntegerSlot};
use jillclimb_policy::{Account, Budget, Fault, Host, Resource};
use jillclimb_realm_lease::Lock;
use jillclimb_snapshot::{
    CapturedCheckpoint, Decoder, Encoder, Reader, RootBinding, RootIssuer, RootKey, RootStamp,
    SnapshotError, Writer,
};
use jillclimb_value::{ObjectId, StringId, SymbolId, Value};

pub use jillclimb_snapshot::HandleId;

// Pack the permanent service reference below the transient count to keep
// slot storage and snapshot budgets unchanged. Only user transfers are
// claimable. A snapshot emits one extra transfer for service authorization.
const SERVICE: usize = 1;
const REF: usize = 2;

/// Synchronous local storage only. The interpreter checks the allocation
/// peak and releases the lock before asking for storage.
pub trait RootHost: Host {
    type Lock<T: Send>: Lock<T> + Send + Sync;
    type RootSlots: AsMut<[RootSlot]> + Send;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>>;
}

/// Retaining a callback input debits the issuing table's original budget.
pub trait Retain<E>: Sync + sealed::Sealed {
    fn binding(&self) -> Result<RootBinding<'_>, Fault<E>>;
    fn check_account(&self, budget: &Budget) -> Result<(), Fault<E>>;
    fn own(&self, budget: &mut Budget, value: Value) -> Result<OwnedValue<'_>, Fault<E>>;
    fn resolve(&self, key: RootKey) -> Result<Value, Fault<E>>;
    fn release(&self, key: RootKey) -> Result<(), Fault<E>>;
}

trait Owner: Sync {
    fn reserve(
        &self,
        id: HandleId,
        expected: ObjectId,
        transfer: Option<Transfer<'_, '_>>,
    ) -> Result<PendingService<'_>, Fault<Infallible>>;
    fn deliver(
        &self,
        publication: Publication<'_>,
        first: Transfer<'_, '_>,
        second: Option<Transfer<'_, '_>>,
    ) -> Result<(), Fault<Infallible>>;
    fn duplicate(&self, id: HandleId) -> Result<OwnedValue<'_>, Fault<Infallible>>;
    fn change(&self, id: HandleId, op: Op<'_, '_>) -> Result<Value, Fault<Infallible>>;
}

/// A root reserved for a paired service for the lifetime of this realm.
#[derive(Clone, Copy)]
pub struct ServiceRoot(RootKey);

impl ServiceRoot {
    pub const fn key(self) -> RootKey {
        self.0
    }
}

pub struct OwnedValue<'r> {
    owner: &'r dyn Owner,
    key: RootKey,
}

impl OwnedValue<'_> {
    pub const fn key(&self) -> RootKey {
        self.key
    }

    pub const fn id(&self) -> HandleId {
        self.key.id()
    }

    /// A temporary slot. Read it again after any execution or snapshot.
    pub fn get(&self) -> Result<Value, Fault<Infallible>> {
        self.owner.change(self.id(), Op::Read)
    }

    /// No allocation. Refuse to wrap even if a client leaks handles.
    pub fn try_clone(&self) -> Result<Self, Fault<Infallible>> {
        self.owner.duplicate(self.id())
    }
}

impl fmt::Debug for OwnedValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OwnedValue { .. }")
    }
}

impl PartialEq for OwnedValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for OwnedValue<'_> {}

impl Drop for OwnedValue<'_> {
    fn drop(&mut self) {
        // A faulty host view cannot authorize reclaiming this root.
        drop(self.owner.change(self.id(), Op::Drop));
    }
}

/// A complete mark keeps its root table and the unsized collector together.
/// Only this loan may rewrite the marked handles, once, after planning.
#[must_use]
pub struct RootTrace<'a, 'h, 'g, H: RootHost> {
    lease: RootLease<'a, 'h, H>,
    gc: &'a mut Gc<'g>,
}

impl<'a, 'h, 'g, H: RootHost> RootTrace<'a, 'h, 'g, H> {
    pub const fn collector(&mut self) -> &mut Gc<'g> {
        self.gc
    }

    pub fn compact(self) -> jillclimb_gc::Result<&'a mut Gc<'g>> {
        self.stage()?.commit()
    }

    /// Prepare the inactive bank while failure still permits an idle
    /// realm to keep its epoch and retry with the original handles.
    pub fn stage(self) -> jillclimb_gc::Result<StagedRoots<'a, 'h, 'g, H>> {
        if self.gc.marking() {
            return Err(Fault::InvalidState);
        }
        let bank = self.lease.0.trace(self.gc)?;
        Ok(StagedRoots(self, bank))
    }
}

/// Dropping this permit abandons the staged bank. Only commit exposes it.
#[must_use]
pub struct StagedRoots<'a, 'h, 'g, H: RootHost>(RootTrace<'a, 'h, 'g, H>, IntegerBank);

impl<'a, 'g, H: RootHost> StagedRoots<'a, '_, 'g, H> {
    pub fn commit(self) -> jillclimb_gc::Result<&'a mut Gc<'g>> {
        let RootTrace { lease, gc } = self.0;
        lease.0.locked(|t| {
            t.current = t.current.other(self.1);
            t.legacy_slots = 0;
            Ok(())
        })?;
        Ok(gc)
    }
}

// Handles borrow the shared table throughout collection and export. Exclude
// overlapping traversals and insertions while allowing clones and drops.
enum Activity {
    Trace,
    Deliver,
}

impl Activity {
    const fn tag(self) -> u8 {
        match self {
            Self::Trace => 1,
            Self::Deliver => 2,
        }
    }
}

struct RootLease<'a, 'h, H: RootHost>(&'a Roots<'h, H>);

impl<H: RootHost> Drop for RootLease<'_, '_, H> {
    fn drop(&mut self) {
        self.0.active.store(0, Ordering::Release);
    }
}

pub struct Roots<'h, H: RootHost> {
    host: &'h H,
    issuer: Option<RootIssuer>,
    active: AtomicU8,
    table: H::Lock<Table<H::RootSlots>>,
}

impl<'h, H: RootHost> Roots<'h, H> {
    pub fn new(host: &'h H, budget: &mut Budget) -> Self {
        Self::restore_legacy(host, budget, 0)
    }

    /// Pre-collection realms use heap slot numbers as their original roots.
    pub fn restore_legacy(host: &'h H, budget: &mut Budget, legacy_slots: u32) -> Self {
        let issuer = RootIssuer::issue(budget);
        let stamp = issuer.as_ref().map(RootIssuer::stamp);
        Self {
            host,
            issuer,
            active: AtomicU8::new(0),
            table: H::Lock::occupied(Table {
                current: Side::First(IntegerBank::EMPTY),
                stamp,
                claims_changed: false,
                slots: None,
                len: 0,
                next: 0,
                restored: 0,
                legacy_slots,
            }),
        }
    }

    /// The host can skip a callback but cannot substitute its reply.
    fn locked<R>(
        &self,
        edit: impl FnOnce(&mut Table<H::RootSlots>) -> Result<R, Fault<Infallible>>,
    ) -> Result<R, Fault<Infallible>> {
        let mut result = Err(Fault::InvalidState);
        let stamp = self.issuer.as_ref().ok_or(Fault::Overflow)?.stamp();
        self.table.with(|table| {
            if table.stamp == Some(stamp) {
                result = edit(table);
            }
        });
        result
    }

    pub fn is_empty(&self) -> bool {
        self.locked(|t| Ok(t.len == 0)).unwrap_or(false)
    }

    pub fn local(&self, value: &OwnedValue<'_>) -> Result<Value, Fault<Infallible>> {
        if self.local_id(value.key).is_none() {
            return Err(Fault::InvalidState);
        }
        value.get()
    }

    /// Inspect a restored function before authorizing its service.
    pub fn pending_service(
        &self,
        id: HandleId,
    ) -> Result<jillclimb_value::ObjectId, Fault<Infallible>> {
        self.locked(|t| t.service(id, true).map(|(_, object)| object))
    }

    /// Under the same VM lease as `pending_service`, convert exactly one
    /// restored transfer after the host has authorized the service.
    pub fn restored_service(
        &self,
        id: HandleId,
        expected: jillclimb_value::ObjectId,
    ) -> Result<PendingService<'_>, Fault<Infallible>> {
        self.reserve(id, expected, None)
    }

    pub fn local_id(&self, key: RootKey) -> Option<HandleId> {
        key.local(self.issuer.as_ref()?)
    }

    pub fn claim(&self, key: RootKey) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        let id = self.local_id(key).ok_or(Fault::InvalidState)?;
        self.take_claim(id, Origin::Local, ClaimKind::Any)
    }

    /// Inspect the kind and consume a pending transfer on the same slot view.
    pub fn claim_object(&self, key: RootKey) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        let id = self.local_id(key).ok_or(Fault::InvalidState)?;
        self.take_claim(id, Origin::Local, ClaimKind::Object)
    }

    pub fn claim_restored(&self, id: HandleId) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        self.take_claim(id, Origin::Saved, ClaimKind::Any)
    }

    pub fn claim_restored_object(&self, id: HandleId) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        self.take_claim(id, Origin::Saved, ClaimKind::Object)
    }

    /// Call inside the table lock. An older key may otherwise consume a
    /// callback whose publication is still subject to rollback on unlock.
    fn check_published(&self) -> Result<(), Fault<Infallible>> {
        if self.active.load(Ordering::Acquire) == Activity::Deliver.tag() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn take_claim(
        &self,
        id: HandleId,
        origin: Origin,
        kind: ClaimKind,
    ) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        let key = RootKey::new(self.issuer.as_ref().ok_or(Fault::Overflow)?, id);
        let mut claim = self.locked(|t| {
            if matches!(origin, Origin::Local) {
                self.check_published()?;
            }
            if matches!(origin, Origin::Saved) && id.index() >= t.restored {
                return Err(Fault::InvalidState);
            }
            let current = t.current;
            let slot = t.find(id)?;
            if matches!(kind, ClaimKind::Object)
                && !matches!(slot.stored.value(current), Value::Object(_))
            {
                return Err(Fault::InvalidState);
            }
            let before = slot.claims();
            let mut counts = slot.balance.counts()?;
            let available = counts.transfers(origin);
            *available = available.checked_sub(1).ok_or(Fault::InvalidState)?;
            counts.refs = counts.refs.checked_add(REF).ok_or(Fault::Overflow)?;
            slot.balance = counts.pack()?;
            let changed = slot.claims() != before;
            t.claims_changed |= changed;
            Ok(Claim(Some(OwnedValue { owner: self, key }), origin))
        })?;
        claim.0.take().ok_or(Fault::InvalidState)
    }

    pub fn legacy(&self, id: jillclimb_value::ObjectId) -> bool {
        self.locked(|t| Ok(id.index() < t.legacy_slots))
            .unwrap_or(false)
    }

    /// Fix the root set under the lock. A concurrent last drop after this
    /// point takes effect on the next trace. Never poll the host or write a
    /// snapshot while holding the lock.
    /// Start with the owner. The lent scanner cannot mark a second table
    /// and relocate unrelated handles on this realm's plan.
    pub fn gc_roots<'a, 'g>(
        &'a self,
        gc: &'a mut Gc<'g, [(); 0]>,
    ) -> jillclimb_gc::Result<RootTrace<'a, 'h, 'g, H>> {
        if !gc.marking() {
            return Err(Fault::InvalidState);
        }
        let lease = self.lease(Activity::Trace)?;
        self.trace(gc)?;
        Ok(RootTrace { lease, gc })
    }

    fn lease(&self, activity: Activity) -> Result<RootLease<'_, 'h, H>, Fault<Infallible>> {
        self.active
            .compare_exchange(0, activity.tag(), Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| Fault::InvalidState)?;
        Ok(RootLease(self))
    }

    fn trace(&self, gc: &mut Gc<'_>) -> jillclimb_gc::Result<IntegerBank> {
        let mut bank = IntegerBank::EMPTY;
        let (len, current, mut order) = self.locked(|t| {
            if gc.marking() {
                t.pack()?;
            }
            Ok((t.len, t.current, RootOrder::new(t.next)))
        })?;
        for i in 0..len {
            gc.check()?;
            let (id, old) = self.locked(|t| t.at(i).map(|slot| (slot.id, slot.stored)))?;
            order.admit(id)?;
            let staged = old.trace(gc, current, &mut bank)?;
            if !gc.marking() {
                // Tracing can poll the host. Check the actual destination
                // and leave the visible value and reference counts intact.
                self.locked(|t| {
                    let slot = t.at(i)?;
                    if slot.id != id
                        || !slot
                            .stored
                            .value(current)
                            .same_representation(old.value(current))
                    {
                        return Err(Fault::InvalidState);
                    }
                    slot.stored = staged;
                    Ok(())
                })?;
            }
        }
        if !gc.marking() {
            gc.poll()?;
        }
        Ok(bank)
    }

    /// Bind the checkpoint to the same table that emitted the final section.
    pub fn finish_realm<W>(
        &self,
        mut out: Encoder<'_, H, W>,
    ) -> Result<CapturedCheckpoint, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        let issuer = self.issuer.as_ref().ok_or(Fault::Overflow)?;
        let high = self.write(&mut out)?;
        out.finish_realm(issuer, high)
    }

    pub fn write<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<u64, SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        self.check_account(out.budget())?;
        // A host writer may reenter after one record has been copied.
        // Keep every saved root in the same object numbering.
        let _lease = self.lease(Activity::Trace).map_err(Fault::widen)?;
        let (next, cap, len) = self
            .locked(|t| {
                // Earlier writer callbacks can release the last reference after GC.
                // Only identities live now get a claim if released during export.
                t.pack()?;
                t.claims_changed = false;
                Ok((t.next, t.capacity(), t.len))
            })
            .map_err(Fault::widen)?;
        out.begin("host_roots")?;
        out.named_u64("next_id", next)?;
        out.named_size("capacity", cap)?;
        out.named_size("count", len)?;
        let mut order = RootOrder::new(next);
        for i in 0..len {
            let (id, value, claims) = self
                .locked(|t| {
                    let current = t.current;
                    let slot = t.at(i)?;
                    let claims = slot.claims().ok_or(Fault::Overflow)?;
                    Ok((slot.id, slot.stored.value(current), claims))
                })
                .map_err(Fault::widen)?;
            // Each loan can expose a different row order. Check the ID
            // copied for this record before handing it to the writer.
            order.admit(id).map_err(Fault::widen)?;
            out.begin("root")?;
            out.named_u64("id", id)?;
            out.named_size("claims", claims)?;
            out.named_value("value", value)?;
            out.end()?;
        }
        out.end()?;
        // A writer callback may transfer claims between row reads. Let it
        // finish, but never certify counts that did not coexist. Export
        // holds the only lease that can clear this flag.
        if self
            .locked(|t| Ok(t.claims_changed))
            .map_err(Fault::widen)?
        {
            return Err(SnapshotError::Busy);
        }
        Ok(next)
    }

    /// A handle borrows its issuing table. Reloading that table in place
    /// could silently redirect an existing handle with the same number.
    pub fn restore<R>(
        host: &'h H,
        input: &mut Decoder<'_, H, R>,
        budget: &mut Budget,
        valid: impl Fn(Value) -> Result<(), Fault<H::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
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
        let issuer = RootIssuer::issue(budget).ok_or(Fault::Overflow)?;
        let guard = budget.reserve(host, jillclimb_policy::live::MemoryBytes, bytes)?;
        let stamp = issuer.stamp();
        let mut table = Table {
            current: Side::First(IntegerBank::EMPTY),
            stamp: Some(stamp),
            claims_changed: false,
            slots: None,
            len,
            next,
            restored: next,
            legacy_slots: 0,
        };
        if capacity != 0 {
            table.slots = Some(Allocation {
                buffer: host.root_slots(capacity)?,
                capacity,
            });
        }
        let mut bank = IntegerBank::EMPTY;
        let slots = table.storage().map_err(Fault::widen)?;
        // The first row witnesses the allocation even in an empty image.
        if let Some(first) = slots.first_mut() {
            if !matches!(first.0, Row::Vacant) {
                return Err(Fault::InvalidState.into());
            }
            first.0 = Row::Empty(stamp);
        }
        let mut previous = None;
        for slot in slots.get_mut(..len).ok_or(Fault::Capacity)? {
            input.begin("root")?;
            let id = input.named_u64("id")?;
            if id >= next || previous.is_some_and(|prev| id <= prev) {
                return Err(SnapshotError::Invalid);
            }
            let pending = input.named_size("claims")?;
            let saved = NonZeroUsize::new(pending).ok_or(SnapshotError::Invalid)?;
            let value = input.named_value("value")?;
            input.end()?;
            valid(value).map_err(SnapshotError::link)?;
            if previous.is_some() && !matches!(slot.0, Row::Vacant) {
                return Err(Fault::InvalidState.into());
            }
            slot.0 = Row::Issued(Issued {
                id,
                stored: Stored::new(stamp, value, &mut bank).map_err(Fault::widen)?,
                balance: Balance::restored(saved),
            });
            previous = Some(id);
        }
        input.end()?;
        table.current = Side::First(bank);
        let table = H::Lock::occupied(table);
        guard.keep();
        Ok(Self {
            host,
            issuer: Some(issuer),
            active: AtomicU8::new(0),
            table,
        })
    }

    /// The realm and its direct root loans share one process-local payer.
    pub fn account(&self) -> Result<Account, Fault<H::Error>> {
        Ok(self.issuer.as_ref().ok_or(Fault::Overflow)?.account())
    }

    /// Keep installed capacity charged even if the final host loan cancels.
    pub fn own(
        &self,
        budget: &mut Budget,
        value: Value,
    ) -> Result<OwnedValue<'_>, Fault<H::Error>> {
        self.check_account(budget)?;
        let lease = self.lease(Activity::Trace).map_err(Fault::widen)?;
        budget.check(self.host)?;
        let acquired = lease.acquire(budget, value);
        budget.check(self.host)?;
        acquired
    }
}

impl<'a, H: RootHost> RootLease<'a, '_, H> {
    /// A grow or budget poll can hand control to the host. Keep the input
    /// in one numbering until the handle owns a reference.
    fn acquire(self, budget: &mut Budget, value: Value) -> Result<OwnedValue<'a>, Fault<H::Error>> {
        let roots = self.0;
        let issuer = roots.issuer.as_ref().ok_or(Fault::Overflow)?;
        let handle = |id| OwnedValue {
            owner: roots,
            key: RootKey::new(issuer, HandleId::new(id)),
        };
        let (existing, cap) = roots
            .locked(|t| {
                let stamp = issuer.stamp();
                let current = t.current;
                let live = t.live()?;
                for slot in live.iter_mut() {
                    let slot = slot.issued(stamp)?;
                    if slot.live() && slot.stored.value(current).same_representation(value) {
                        // The same loan must also support reading and dropping the handle.
                        let id = slot.id;
                        RootSlot::find(live, stamp, id)?.acquire()?;
                        return Ok((Some(handle(id)), 0));
                    }
                }
                if t.next == u64::MAX {
                    return Err(Fault::Overflow);
                }
                if t.len == t.capacity() {
                    t.pack()?;
                }
                if t.len < t.capacity() {
                    return Ok((Some(handle(t.insert(value, &mut None)?)), 0));
                }
                Ok::<_, Fault<Infallible>>((None, t.capacity()))
            })
            .map_err(Fault::widen)?;
        if let Some(owned) = existing {
            return Ok(owned);
        }
        let minimum = cap.checked_add(1).ok_or(Fault::Overflow)?;
        let maximum = room(budget)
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
        let mut storage = Some(Allocation {
            buffer: roots.host.root_slots(capacity)?,
            capacity,
        });
        // Check the payer after allocation and keep the charge exactly
        // when the replacement is installed. No host poll under the lock.
        let charge = budget.reserve(roots.host, jillclimb_policy::live::MemoryBytes, delta)?;
        let owned = roots
            .locked(|t| {
                if t.capacity() != cap {
                    return Err(Fault::InvalidState);
                }
                let id = t.insert(value, &mut storage)?;
                charge.keep();
                Ok(handle(id))
            })
            .map_err(Fault::widen)?;
        // The host may unwind on unlocking or retiring the allocation.
        // Capacity is already paid and the acquired handle owns its count.
        drop(storage);
        Ok(owned)
    }
}

impl<H: RootHost> sealed::Sealed for Roots<'_, H> {}

impl<H: RootHost> Retain<H::Error> for Roots<'_, H> {
    fn binding(&self) -> Result<RootBinding<'_>, Fault<H::Error>> {
        Ok(self.issuer.as_ref().ok_or(Fault::Overflow)?.binding())
    }

    fn check_account(&self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        self.account()?.check(budget)
    }

    fn own(&self, budget: &mut Budget, value: Value) -> Result<OwnedValue<'_>, Fault<H::Error>> {
        Self::own(self, budget, value)
    }

    fn resolve(&self, key: RootKey) -> Result<Value, Fault<H::Error>> {
        let id = self.local_id(key).ok_or(Fault::InvalidState)?;
        self.change(id, Op::Read).map_err(Fault::widen)
    }
    fn release(&self, key: RootKey) -> Result<(), Fault<H::Error>> {
        let id = self.local_id(key).ok_or(Fault::InvalidState)?;
        self.change(id, Op::Release).map_err(Fault::widen)?;
        Ok(())
    }
}

impl<H: RootHost> Owner for Roots<'_, H> {
    fn reserve(
        &self,
        id: HandleId,
        expected: ObjectId,
        transfer: Option<Transfer<'_, '_>>,
    ) -> Result<PendingService<'_>, Fault<Infallible>> {
        let key = RootKey::new(self.issuer.as_ref().ok_or(Fault::Overflow)?, id);
        let restored = transfer.is_none();
        self.locked(|t| {
            let (slot, object) = t.service(id, restored)?;
            if object != expected {
                return Err(Fault::InvalidState);
            }
            let before = slot.claims();
            let mut counts = slot.balance.counts()?;
            if transfer.is_some() {
                counts.release()?;
            } else {
                counts.saved = counts.saved.checked_sub(1).ok_or(Fault::InvalidState)?;
            }
            counts.refs |= SERVICE;
            slot.balance = counts.pack()?;
            if let Some(transfer) = transfer {
                transfer.commit();
            }
            let changed = slot.claims() != before;
            t.claims_changed |= changed;
            Ok(PendingService {
                owner: self,
                key,
                restored,
            })
        })
    }

    fn deliver(
        &self,
        mut publication: Publication<'_>,
        first: Transfer<'_, '_>,
        second: Option<Transfer<'_, '_>>,
    ) -> Result<(), Fault<Infallible>> {
        let left = first.0.as_ref().ok_or(Fault::InvalidState)?.key;
        let first_id = self.local_id(left).ok_or(Fault::InvalidState)?;
        self.issuer
            .as_ref()
            .ok_or(Fault::Overflow)?
            .account()
            .check(publication.budget)?;
        publication.poll()?;
        let _delivery = self.lease(Activity::Deliver)?;
        let pending = self.locked(|t| {
            let Some(second) = second else {
                let slot = t.find(first_id)?;
                let before = slot.claims();
                slot.balance = slot.balance.persisted(Origin::Local)?;
                first.commit();
                t.claims_changed |= before != slot.claims();
                return Ok(PendingKeys(self, left, None));
            };
            let right = second.0.as_ref().ok_or(Fault::InvalidState)?.key;
            let second_id = self.local_id(right).ok_or(Fault::InvalidState)?;
            let stamp = t.stamp.ok_or(Fault::Overflow)?;
            let rows = t.live()?;
            let first_pos =
                RootSlot::position(rows, first_id.index()).ok_or(Fault::InvalidState)?;
            let second_pos =
                RootSlot::position(rows, second_id.index()).ok_or(Fault::InvalidState)?;
            let [first_slot, second_slot] = rows
                .get_disjoint_mut([first_pos, second_pos])
                .map_err(|_| Fault::InvalidState)?;
            let first_slot = first_slot.issued(stamp)?;
            let second_slot = second_slot.issued(stamp)?;
            let before = (first_slot.claims(), second_slot.claims());
            let first_balance = first_slot.balance.persisted(Origin::Local)?;
            let second_balance = second_slot.balance.persisted(Origin::Local)?;
            first_slot.balance = first_balance;
            second_slot.balance = second_balance;
            first.commit();
            second.commit();
            t.claims_changed |= before != (first_slot.claims(), second_slot.claims());
            Ok(PendingKeys(self, left, Some(right)))
        });
        // The lock can publish cancellation after running the edit. Keep
        // both the rollback and the lease until the last stop check.
        publication.poll()?;
        let _delivered = core::mem::ManuallyDrop::new(pending?);
        Ok(())
    }

    fn duplicate(&self, id: HandleId) -> Result<OwnedValue<'_>, Fault<Infallible>> {
        let key = RootKey::new(self.issuer.as_ref().ok_or(Fault::Overflow)?, id);
        self.locked(|t| {
            t.find(id)?.acquire()?;
            Ok(OwnedValue { owner: self, key })
        })
    }

    fn change(&self, id: HandleId, op: Op<'_, '_>) -> Result<Value, Fault<Infallible>> {
        self.locked(|t| {
            let current = t.current;
            let slot = match &op {
                Op::Release => {
                    self.check_published()?;
                    t.find(id)?
                }
                Op::Drop
                | Op::CancelKey
                | Op::CancelService(_)
                | Op::Persist(_, TransferKind::Rollback(_)) => t.retiring(id)?,
                Op::Read | Op::Persist(_, TransferKind::Publish) => t.find(id)?,
            };
            let before = slot.claims();
            match op {
                Op::Drop => {
                    let mut counts = slot.balance.counts()?;
                    counts.release()?;
                    slot.balance = counts.pack()?;
                }
                Op::Release | Op::CancelKey => {
                    let mut counts = slot.balance.counts()?;
                    counts.local = counts.local.checked_sub(1).ok_or(Fault::InvalidState)?;
                    slot.balance = counts.pack()?;
                }
                Op::CancelService(restored) => {
                    let mut counts = slot.balance.counts()?;
                    if counts.refs & SERVICE == 0 {
                        return Err(Fault::InvalidState);
                    }
                    if restored {
                        counts.saved = counts.saved.checked_add(1).ok_or(Fault::Overflow)?;
                    }
                    counts.refs &= !SERVICE;
                    slot.balance = counts.pack()?;
                }
                Op::Persist(transfer, kind) => {
                    let origin = match kind {
                        TransferKind::Publish => Origin::Local,
                        TransferKind::Rollback(origin) => origin,
                    };
                    slot.balance = slot.balance.persisted(origin)?;
                    transfer.commit();
                }
                Op::Read => return Ok(slot.stored.value(current)),
            }
            let value = slot.stored.value(current);
            let changed = slot.claims() != before;
            t.claims_changed |= changed;
            Ok(value)
        })
    }
}

#[derive(Clone, Copy)]
enum ClaimKind {
    Any,
    Object,
}

/// Hold the rollback obligation across unlock and final peer admission.
/// Dropping the reservation returns a saved claim or retires the reference.
#[must_use]
pub struct PendingService<'a> {
    owner: &'a dyn Owner,
    key: RootKey,
    restored: bool,
}

impl PendingService<'_> {
    /// Publish without another host loan or poll.
    pub const fn commit(self) -> ServiceRoot {
        let key = self.key;
        let _permanent = core::mem::ManuallyDrop::new(self);
        ServiceRoot(key)
    }
}

impl Drop for PendingService<'_> {
    fn drop(&mut self) {
        drop(
            self.owner
                .change(self.key.id(), Op::CancelService(self.restored)),
        );
    }
}

/// Until the host delivers the edit, return the claim on unwind. Like
/// dropping a handle, recovery requires the host to lend its storage again.
struct Claim<'r>(Option<OwnedValue<'r>>, Origin);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if let Some(root) = self.0.take() {
            drop(transfer(root, TransferKind::Rollback(self.1)));
        }
    }
}

/// The caller owns the reference until the lock actually converts its count.
/// Commit inside the edit so an unwind after unlocking cannot drop it twice.
struct Transfer<'a, 'r>(&'a mut Option<OwnedValue<'r>>);

impl Transfer<'_, '_> {
    const fn commit(self) {
        let _transferred = core::mem::ManuallyDrop::new(self.0.take());
    }
}

/// No caller owns the saved keys until the host returns from the edit.
/// Release the unpublished claims if it unlocks and then unwinds.
struct PendingKeys<'a>(&'a dyn Owner, RootKey, Option<RootKey>);

impl Drop for PendingKeys<'_> {
    fn drop(&mut self) {
        for key in core::iter::once(self.1).chain(self.2) {
            drop(self.0.change(key.id(), Op::CancelKey));
        }
    }
}

enum TransferKind {
    Publish,
    Rollback(Origin),
}

enum Op<'a, 'r> {
    Read,
    Drop,
    Persist(Transfer<'a, 'r>, TransferKind),
    Release,
    CancelKey,
    CancelService(bool),
}

struct Allocation<B> {
    buffer: B,
    capacity: usize,
}

impl<B: AsMut<[RootSlot]>> Allocation<B> {
    fn lend(&mut self) -> Result<&mut [RootSlot], Fault<Infallible>> {
        let slots = self.buffer.as_mut();
        if slots.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        Ok(slots)
    }
}

/// A traversal of opaque storage must visit issued IDs in increasing order.
struct RootOrder {
    next: u64,
    previous: Option<u64>,
}

impl RootOrder {
    const fn new(next: u64) -> Self {
        Self {
            next,
            previous: None,
        }
    }

    fn check(mut self, stamp: RootStamp, slots: &mut [RootSlot]) -> Result<(), Fault<Infallible>> {
        for slot in slots {
            self.admit(slot.issued(stamp)?.id)?;
        }
        Ok(())
    }

    fn admit(&mut self, id: u64) -> Result<(), Fault<Infallible>> {
        if id >= self.next || self.previous.is_some_and(|prev| id <= prev) {
            return Err(Fault::InvalidState);
        }
        self.previous = Some(id);
        Ok(())
    }
}

struct Table<B> {
    claims_changed: bool,
    current: Side,
    stamp: Option<RootStamp>,
    slots: Option<Allocation<B>>,
    len: usize,
    next: u64,
    restored: u64,
    legacy_slots: u32,
}

impl<B: AsMut<[RootSlot]>> Table<B> {
    fn capacity(&self) -> usize {
        self.slots.as_ref().map_or(0, |slots| slots.capacity)
    }
    fn storage(&mut self) -> Result<&mut [RootSlot], Fault<Infallible>> {
        match &mut self.slots {
            Some(storage) => storage.lend(),
            None => Ok(&mut []),
        }
    }
    fn live(&mut self) -> Result<&mut [RootSlot], Fault<Infallible>> {
        let len = self.len;
        self.storage()?.get_mut(..len).ok_or(Fault::Capacity)
    }
    fn find(&mut self, id: HandleId) -> Result<&mut Issued, Fault<Infallible>> {
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        RootSlot::find(self.live()?, stamp, id.index())
    }
    /// A destructor cannot ask its caller to retry a failed search. Recover
    /// a moved, non-copyable row only when the same loan proves its issuer.
    fn retiring(&mut self, id: HandleId) -> Result<&mut Issued, Fault<Infallible>> {
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        // Retirement needs only the issued row, even on a short loan.
        // Bound the search by the paid capacity and never install this view.
        let allocation = self.slots.as_mut().ok_or(Fault::Capacity)?;
        let rows = allocation.buffer.as_mut();
        let limit = rows.len().min(allocation.capacity);
        let slots = rows.get_mut(..limit).ok_or(Fault::Capacity)?;
        let live = slots.get(..self.len.min(limit)).ok_or(Fault::Capacity)?;
        let id = id.index();
        let issued = |s: &RootSlot| matches!(&s.0, Row::Issued(slot) if slot.id == id && slot.stored.stamp() == stamp);
        // Reordering can move the only issued row into spare capacity.
        let i = RootSlot::position(live, id)
            .filter(|&i| live.get(i).is_some_and(issued))
            .or_else(|| slots.iter().position(issued))
            .ok_or(Fault::InvalidState)?;
        slots.get_mut(i).ok_or(Fault::Capacity)?.issued(stamp)
    }
    fn service(
        &mut self,
        id: HandleId,
        restored: bool,
    ) -> Result<(&mut Issued, ObjectId), Fault<Infallible>> {
        if restored && id.index() >= self.restored {
            return Err(Fault::InvalidState);
        }
        let current = self.current;
        let slot = self.find(id)?;
        let Value::Object(object) = slot.stored.value(current) else {
            return Err(Fault::InvalidState);
        };
        let counts = slot.balance.counts()?;
        if counts.refs & SERVICE != 0 || restored && counts.saved == 0 {
            return Err(Fault::InvalidState);
        }
        Ok((slot, object))
    }
    fn at(&mut self, i: usize) -> Result<&mut Issued, Fault<Infallible>> {
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        self.live()?
            .get_mut(i)
            .ok_or(Fault::Capacity)?
            .issued(stamp)
    }
    /// Reject missing or reordered identities on the loan we will move from.
    fn ordered(&mut self) -> Result<&mut [RootSlot], Fault<Infallible>> {
        let order = RootOrder::new(self.next);
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        let slots = self.live()?;
        order.check(stamp, slots)?;
        Ok(slots)
    }
    fn pack(&mut self) -> Result<(), Fault<Infallible>> {
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        let slots = self.ordered()?;
        let mut n = 0usize;
        for i in 0..slots.len() {
            let slot = slots.get_mut(i).ok_or(Fault::Capacity)?;
            if slot.issued(stamp)?.live() {
                if n != i {
                    let moved = core::mem::take(slot);
                    *slots.get_mut(n).ok_or(Fault::Capacity)? = moved;
                }
                n = n.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                slot.0 = Row::Vacant;
            }
        }
        if n == 0
            && let Some(first) = slots.first_mut()
        {
            first.0 = Row::Empty(stamp);
        }
        self.len = n;
        Ok(())
    }
    /// Initialize the complete replacement in one host loan before publishing
    /// its allocation, identity and charge. Refusal leaves the table unchanged.
    fn insert(
        &mut self,
        value: Value,
        replacement: &mut Option<Allocation<B>>,
    ) -> Result<u64, Fault<Infallible>> {
        let id = self.next;
        let next = id.checked_add(1).ok_or(Fault::Overflow)?;
        let i = self.len;
        let len = i.checked_add(1).ok_or(Fault::Overflow)?;
        let stamp = self.stamp.ok_or(Fault::Overflow)?;
        let mut current = self.current;
        let stored = Stored::new(stamp, value, current.bank())?;
        let slot = match replacement {
            Some(storage) => {
                let slots = storage.lend()?;
                let entries = self.ordered()?;
                let (prefix, suffix) = slots
                    .split_at_mut_checked(entries.len())
                    .ok_or(Fault::Capacity)?;
                let slot = suffix.first_mut().ok_or(Fault::Capacity)?;
                if !matches!(slot.0, Row::Vacant)
                    || prefix.iter().any(|row| !matches!(row.0, Row::Vacant))
                {
                    return Err(Fault::InvalidState);
                }
                for (target, source) in prefix.iter_mut().zip(entries) {
                    *target = core::mem::take(source);
                }
                slot
            }
            None => {
                let slots = self.slots.as_mut().ok_or(Fault::Capacity)?.lend()?;
                // A shifted loan can expose a vacant target outside the live table.
                let (prefix, spare) = slots.split_at_mut_checked(i).ok_or(Fault::Capacity)?;
                RootOrder::new(id).check(stamp, prefix)?;
                let slot = spare.first_mut().ok_or(Fault::Capacity)?;
                match slot.0 {
                    Row::Empty(owner) if i == 0 && owner == stamp => {}
                    Row::Vacant if i > 0 => {}
                    Row::Empty(_) | Row::Vacant | Row::Issued(_) => {
                        return Err(Fault::InvalidState);
                    }
                }
                slot
            }
        };
        slot.0 = Row::Issued(Issued {
            id,
            stored,
            balance: Balance::ONE,
        });
        if replacement.is_some() {
            core::mem::swap(&mut self.slots, replacement);
        }
        self.current = current;
        self.next = next;
        self.len = len;
        Ok(id)
    }
}

/// A host can allocate vacant storage but cannot duplicate a transfer.
#[derive(Default)]
pub struct RootSlot(Row);

#[derive(Default)]
enum Row {
    #[default]
    Vacant,
    // An empty installed allocation still needs an issuer on its next loan.
    Empty(RootStamp),
    Issued(Issued),
}

impl RootSlot {
    fn position(live: &[Self], id: u64) -> Option<usize> {
        live.binary_search_by_key(&Some(id), |s| match &s.0 {
            Row::Issued(slot) => Some(slot.id),
            Row::Empty(_) | Row::Vacant => None,
        })
        .ok()
    }

    fn find(
        live: &mut [Self],
        stamp: RootStamp,
        id: u64,
    ) -> Result<&mut Issued, Fault<Infallible>> {
        let i = Self::position(live, id).ok_or(Fault::InvalidState)?;
        let slot = live.get_mut(i).ok_or(Fault::Capacity)?.issued(stamp)?;
        if !slot.live() {
            return Err(Fault::InvalidState);
        }
        Ok(slot)
    }

    fn issued(&mut self, stamp: RootStamp) -> Result<&mut Issued, Fault<Infallible>> {
        let Row::Issued(slot) = &mut self.0 else {
            return Err(Fault::InvalidState);
        };
        if slot.stored.stamp() != stamp {
            return Err(Fault::InvalidState);
        }
        Ok(slot)
    }
}

/// Dropping the last reference during traversal preserves the issued identity
/// until packing. Vacant capacity has no identity, including zero.
struct Issued {
    id: u64,
    stored: Stored,
    balance: Balance,
}

impl Issued {
    /// Clones share one claim. Explicit transfers and the service
    /// reservation each need their own.
    fn claims(&self) -> Option<usize> {
        self.balance.counts().ok()?.claims()
    }

    const fn live(&self) -> bool {
        self.balance.large != 0 || self.balance.tail != 0
    }

    fn acquire(&mut self) -> Result<(), Fault<Infallible>> {
        let mut counts = self.balance.counts()?;
        counts.refs = counts.refs.checked_add(REF).ok_or(Fault::Overflow)?;
        self.balance = counts.pack()?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Local,
    Saved,
}

/// A clear low bit in the tail reserves the rest for aliases and the
/// service. The transfer counts then split the other word evenly.
/// When either count needs more room, the low byte gives the smaller
/// count's width and the larger count's origin. Only the smaller count
/// shares space with the aliases.
struct Balance {
    large: usize,
    tail: usize,
}

impl Balance {
    const HALF: u32 = usize::BITS >> 1;
    const MASK: usize = usize::MAX >> Self::HALF;
    const WIDE: usize = 1;
    const SAVED: usize = 1 << (u8::BITS - 1);
    const HEADER: usize = 1 << u8::BITS;
    const ONE: Self = Self {
        large: 0,
        tail: REF << 1,
    };

    fn persisted(&self, origin: Origin) -> Result<Self, Fault<Infallible>> {
        let mut counts = self.counts()?;
        counts.release()?;
        let available = counts.transfers(origin);
        *available = available.checked_add(1).ok_or(Fault::Overflow)?;
        counts.pack()
    }

    const fn restored(saved: NonZeroUsize) -> Self {
        Self {
            large: saved.get(),
            tail: Self::SAVED | Self::WIDE,
        }
    }

    fn counts(&self) -> Result<Counts, Fault<Infallible>> {
        if self.tail & Self::WIDE == 0 {
            return Ok(Counts {
                saved: self.large >> Self::HALF,
                local: self.large & Self::MASK,
                refs: self.tail >> 1,
            });
        }
        let width =
            u32::try_from((self.tail & (Self::SAVED - 1)) >> 1).map_err(|_| Fault::InvalidState)?;
        let radix = 1usize.checked_shl(width).ok_or(Fault::InvalidState)?;
        let pair = self.tail >> u8::BITS;
        let small = pair & radix.checked_sub(1).ok_or(Fault::InvalidState)?;
        let refs = pair.checked_shr(width).ok_or(Fault::InvalidState)?;
        let (saved, local) = if self.tail & Self::SAVED == 0 {
            (small, self.large)
        } else {
            (self.large, small)
        };
        Ok(Counts { saved, local, refs })
    }
}

struct Counts {
    saved: usize,
    local: usize,
    refs: usize,
}

impl Counts {
    fn claims(&self) -> Option<usize> {
        self.saved
            .checked_add(self.local)?
            .checked_add(usize::from(self.refs >= REF))?
            .checked_add(self.refs & SERVICE)
            .map(|count| count.max(1))
    }

    fn pack(&self) -> Result<Balance, Fault<Infallible>> {
        if (self.saved | self.local) <= Balance::MASK {
            return Ok(Balance {
                large: (self.saved << Balance::HALF) | self.local,
                tail: self.refs.checked_mul(2).ok_or(Fault::Overflow)?,
            });
        }
        // Even the wide balance must fit one snapshot claim count.
        self.claims().ok_or(Fault::Overflow)?;
        let (large, small, kind) = if self.local >= self.saved {
            (self.local, self.saved, 0)
        } else {
            (self.saved, self.local, Balance::SAVED)
        };
        let width = usize::BITS
            .checked_sub(small.leading_zeros())
            .ok_or(Fault::Overflow)?;
        let radix = 1usize.checked_shl(width).ok_or(Fault::Overflow)?;
        // Leave room for the first alias even after persisting the last one.
        radix
            .checked_mul((REF | SERVICE) * Balance::HEADER)
            .ok_or(Fault::Overflow)?;
        let pair = self.refs.checked_mul(radix).ok_or(Fault::Overflow)? | small;
        let width = usize::try_from(width).map_err(|_| Fault::Overflow)?;
        let tail = pair.checked_mul(Balance::HEADER).ok_or(Fault::Overflow)?
            | kind
            | (width << 1)
            | Balance::WIDE;
        Ok(Balance { large, tail })
    }

    const fn transfers(&mut self, origin: Origin) -> &mut usize {
        match origin {
            Origin::Local => &mut self.local,
            Origin::Saved => &mut self.saved,
        }
    }

    fn release(&mut self) -> Result<(), Fault<Infallible>> {
        self.refs = self.refs.checked_sub(REF).ok_or(Fault::InvalidState)?;
        Ok(())
    }
}

/// A pair of movable indices fits in the payload of a number. Readers
/// use one side for the whole table while collection stages the other.
#[derive(Clone, Copy)]
enum Side {
    First(IntegerBank),
    Second(IntegerBank),
}

impl Side {
    const fn other(self, bank: IntegerBank) -> Self {
        match self {
            Self::First(_) => Self::Second(bank),
            Self::Second(_) => Self::First(bank),
        }
    }

    const fn bank(&mut self) -> &mut IntegerBank {
        match self {
            Self::First(bank) | Self::Second(bank) => bank,
        }
    }

    const fn read<T>(self, pair: (T, T)) -> T
    where
        T: Copy,
    {
        match self {
            Self::First(_) => pair.0,
            Self::Second(_) => pair.1,
        }
    }

    fn stage<T>(self, pair: &mut (T, T), value: T) {
        match self {
            Self::First(_) => pair.1 = value,
            Self::Second(_) => pair.0 = value,
        }
    }
}

/// The stamp follows the tag in every variant, keeping the payload aligned
/// and the original paid slot size without reducing the width of any value.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Stored {
    Undefined(RootStamp),
    Null(RootStamp),
    Boolean(RootStamp, bool),
    Number(RootStamp, f64),
    String(RootStamp, (StringId, StringId)),
    Object(RootStamp, (ObjectId, ObjectId)),
    Symbol(RootStamp, (SymbolId, SymbolId)),
    BigInt(RootStamp, (IntegerSlot, IntegerSlot)),
}
const _: [(); size_of::<(u64, Value, usize, usize)>()] = [(); size_of::<RootSlot>()];

impl Stored {
    fn new(stamp: RootStamp, value: Value, bank: &mut IntegerBank) -> jillclimb_gc::Result<Self> {
        Ok(match value {
            Value::Undefined => Self::Undefined(stamp),
            Value::Null => Self::Null(stamp),
            Value::Boolean(v) => Self::Boolean(stamp, v),
            Value::Number(v) => Self::Number(stamp, v),
            Value::String(v) => Self::String(stamp, (v, v)),
            Value::Object(v) => Self::Object(stamp, (v, v)),
            Value::Symbol(v) => Self::Symbol(stamp, (v, v)),
            Value::BigInt(v) => {
                let slot = bank.admit(v).ok_or(Fault::InvalidState)?;
                Self::BigInt(stamp, (slot, slot))
            }
        })
    }

    const fn stamp(self) -> RootStamp {
        match self {
            Self::Undefined(s)
            | Self::Null(s)
            | Self::Boolean(s, _)
            | Self::Number(s, _)
            | Self::String(s, _)
            | Self::Object(s, _)
            | Self::Symbol(s, _)
            | Self::BigInt(s, _) => s,
        }
    }
    fn trace(
        mut self,
        gc: &mut Gc<'_>,
        mut current: Side,
        bank: &mut IntegerBank,
    ) -> jillclimb_gc::Result<Self> {
        match &mut self {
            Self::Object(_, pair) => {
                let next = gc.object(current.read(*pair))?;
                current.stage(pair, next)
            }
            Self::String(_, pair) => {
                let next = gc.string(current.read(*pair))?;
                current.stage(pair, next)
            }
            Self::Symbol(_, pair) => {
                let next = gc.symbol(current.read(*pair))?;
                current.stage(pair, next)
            }
            Self::BigInt(_, pair) => {
                let slot = current.read(*pair);
                let next = gc.bigint(current.bank().read(slot))?;
                current.stage(pair, bank.admit(next).ok_or(Fault::InvalidState)?)
            }
            Self::Undefined(_) | Self::Null(_) | Self::Boolean(..) | Self::Number(..) => {}
        }
        Ok(self)
    }

    const fn value(self, mut current: Side) -> Value {
        match self {
            Self::Undefined(_) => Value::Undefined,
            Self::Null(_) => Value::Null,
            Self::Boolean(_, v) => Value::Boolean(v),
            Self::Number(_, v) => Value::Number(v),
            Self::String(_, pair) => Value::String(current.read(pair)),
            Self::Object(_, pair) => Value::Object(current.read(pair)),
            Self::Symbol(_, pair) => Value::Symbol(current.read(pair)),
            Self::BigInt(_, pair) => {
                let slot = current.read(pair);
                Value::BigInt(current.bank().read(slot))
            }
        }
    }
}

/// Keep the dispatch's stop signal and its meter until keys can escape.
pub struct Publication<'a> {
    host: &'a dyn CheckPublication,
    budget: &'a mut Budget,
}

impl<'a> Publication<'a> {
    pub const fn new(host: &'a impl Host, budget: &'a mut Budget) -> Self {
        Self { host, budget }
    }

    /// Latch any stop on the originating dispatch before publishing an effect.
    pub fn poll(&mut self) -> Result<(), Fault<Infallible>> {
        self.host.poll(self.budget)
    }

    /// Retire this transfer if cancellation or unwind interrupts delivery.
    pub fn input(self, root: OwnedValue<'_>) -> Result<RootKey, Fault<Infallible>> {
        let key = root.key;
        let owner = root.owner;
        owner.deliver(self, Transfer(&mut Some(root)), None)?;
        Ok(key)
    }

    /// Publish distinct references together on one checked host loan.
    pub fn pair(
        self,
        first: OwnedValue<'_>,
        second: OwnedValue<'_>,
    ) -> Result<(RootKey, RootKey), Fault<Infallible>> {
        let owner = first.owner;
        let keys = (first.key, second.key);
        owner.deliver(
            self,
            Transfer(&mut Some(first)),
            Some(Transfer(&mut Some(second))),
        )?;
        Ok(keys)
    }
}

trait CheckPublication: Sync {
    fn poll(&self, budget: &mut Budget) -> Result<(), Fault<Infallible>>;
}

impl<H: Host> CheckPublication for H {
    fn poll(&self, budget: &mut Budget) -> Result<(), Fault<Infallible>> {
        budget.poll(self).map_err(jillclimb_policy::Stop::fault)
    }
}

/// Transfer one reference without separating its number from its issuer.
pub fn persist(root: OwnedValue<'_>) -> Result<RootKey, Fault<Infallible>> {
    transfer(root, TransferKind::Publish)
}

fn transfer(root: OwnedValue<'_>, kind: TransferKind) -> Result<RootKey, Fault<Infallible>> {
    let owner = root.owner;
    let key = root.key;
    let mut local = Some(root);
    owner.change(key.id(), Op::Persist(Transfer(&mut local), kind))?;
    Ok(key)
}

/// Reserve the authenticated callee without exposing a claimable transfer.
pub fn service(
    root: OwnedValue<'_>,
    callee: jillclimb_value::ObjectId,
) -> Result<ServiceRoot, Fault<Infallible>> {
    Ok(prepare_service(root, callee)?.commit())
}

/// Reserve against a single issuer and let the caller finish peer checks.
pub fn prepare_service(
    root: OwnedValue<'_>,
    callee: ObjectId,
) -> Result<PendingService<'_>, Fault<Infallible>> {
    let table = root.owner;
    let id = root.id();
    let mut local = Some(root);
    table.reserve(id, callee, Some(Transfer(&mut local)))
}

const fn room(budget: &Budget) -> usize {
    let limit = match budget.policy().limit(Resource::MemoryBytes) {
        jillclimb_policy::Limit::Unlimited => usize::MAX,
        jillclimb_policy::Limit::Finite(n) => n,
    };
    limit.saturating_sub(budget.used(Resource::MemoryBytes))
}
