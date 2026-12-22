//! Instance-local storage. Handles address flat slots, so cycles never
//! require native recursion, even during destruction.
#![no_std]

use core::convert::Infallible;
use core::num::{NonZeroU32, NonZeroUsize};
use core::ops::{ControlFlow, Deref, DerefMut, Range};
use core::pin::pin;

use climb_identity::{Handoff, Identity, Issuer, Stamp};
use jillclimb_collection::{
    CollectionAccess, CollectionId, CollectionIterator, CollectionSlot, Collections, KeyedTables,
};
use jillclimb_date::DateValue;
use jillclimb_disposal::{Action, List, Method, Mode, Stack};
use jillclimb_duration::Duration;
use jillclimb_for_in::Replay;
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_generator_close::GeneratorClose;
use jillclimb_heap_record::{KeyRole, Parameter, RegistrationLink};
use jillclimb_heap_sequence::{GlobalLink, RootVacancy};
use jillclimb_heap_storage::{Bound, Storage};
use jillclimb_intrinsic::{
    Builtin, Intrinsic, IteratorField, OriginalFunction, RegExpMethod, WellKnownSymbol,
};
use jillclimb_iterator_state::{
    BufferKind, Buffered, Cursor as LazyCursor, LazyYield, Position as LazyPosition,
    Start as LazyStart, State as Helper,
};
use jillclimb_policy::{
    Account, Budget, Cancellation, Capability, Fault, Host, Limit, Reservation, Resource, Stop,
    live,
};
use jillclimb_private_element::{Link, Lookup as PrivateLookup, Member, StoredLink};
use jillclimb_property::{ArrayIndex, Change, Descriptor, Kind, Partial, array_index};
use jillclimb_property_index::{InvalidLink, Links};
use jillclimb_segment::{Segment, Segmenter};
use jillclimb_snapshot::{
    Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Traversal, Writer,
};
use jillclimb_string_index::{
    Digest, Index, Placement, Probe, Root as StringRoot, Roots as StringRoots, SearchRow, Vacancy,
};
use jillclimb_utf16::{CodePoint, EncodedUnits, PointWriter};
use jillclimb_value::{
    ExportId, ModuleName, ObjectId, ParameterId, PrivateId, PropertyKey, RealmId, StringId,
    SymbolId, Value,
};
use jillclimb_weak_cell::{Cell, Holding, Target};

pub use jillclimb_for_in::{ForIn, ForInId, ForInKey, ForInKeyId, ForInList};
pub use jillclimb_heap_record::{ClassField, JointItem};
pub use jillclimb_heap_storage::{copy, copy_funded};
pub use jillclimb_module_owner::{ModuleHeap, ScopeOwner};
pub use jillclimb_namespace::{PropertyRead, Target as NamespaceTarget};
pub use jillclimb_object_kind::{
    ActiveIterator, ArrayIteration, AwaitHandler, ExtensionId, GeneratorState, HostCallable,
    HostFunctionKey, JointIterator, JointKind, ProxyKind, ProxySlots, ZipMode,
};
pub use jillclimb_private_element::{
    PrivateBinding, PrivateDeclaration, PrivateElement, PrivateFunctions, PrivateSet,
};
pub use jillclimb_string_index::declared_units;

pub const INTL_FALLBACK: &str = "IntlLegacyConstructedSymbol";

pub const LAST_INDEX: &[u8; 9] = b"lastIndex";
// Leave room to regrow and avoid replacing modest buffers.
const MIN_TRIM_BYTES: usize = 1 << 20;
const TRIM_RATIO: usize = 4;
const TRIM_HEADROOM: usize = 2;
const LENGTH: &[u16] = &[108, 101, 110, 103, 116, 104];
const STRING_CHUNK: usize = 256;

/// Bounds requested for a live alias. The buffer supplies its own shape.
pub enum BufferAlias {
    Data {
        byte_offset: usize,
        byte_length: Option<usize>,
    },
    Elements {
        element: jillclimb_binary::ElementType,
        byte_offset: usize,
        length: Option<usize>,
    },
}

/// Both views must expose the same stable, initialized storage. Only the
/// caller's requested number of slots may be exposed.
pub trait HeapHost: Host {
    /// Detached cursors can outlive heap borrows. Hosts may isolate their
    /// frame numbers in a separate issuer, even when using the same storage.
    const KEY_FRAMES: &'static KeyFrames = {
        static FRAMES: KeyFrames = KeyFrames::new();
        &FRAMES
    };

    type HeapSlots: AsRef<[HeapSlot]> + AsMut<[HeapSlot]> + Send + Sync;
    type StringUnits: AsRef<[u16]> + AsMut<[u16]> + Send + Sync;

    fn heap_slots(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::HeapSlots, Self::Error>> + Send;
    fn string_units(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::StringUnits, Self::Error>> + Send;
}

/// Measure or render already collected data. The second pass must not
/// repeat guest effects while the string borrows the heap's free space.
pub trait Render<H>
where
    H: Host,
{
    fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> impl Future<Output = Result<usize, Fault<H::Error>>> + Send;
}

/// Write every unit of an exact-size result without reading unpublished
/// storage. Retain the producer's position while awaiting more fuel.
pub trait Generate<H: Host> {
    fn generate(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: &mut UnitWriter<'_>,
    ) -> impl Future<Output = Result<(), Fault<H::Error>>> + Send;
}

/// The borrowed heap is dynamically sized. Even a batch passing this view
/// to a helper cannot replace the backing heap under a saved cursor.
pub struct Heap<H: HeapHost, Marker: ?Sized = [()]> {
    owner: Option<ExtensionOwner>,
    // Backing stores keep their association through compaction; detached
    // cursors tied to numeric slot positions must instead expire.
    root_table: Option<jillclimb_snapshot::HeapRoots>,
    storage_owner: Option<HeapIdentity>,
    cursor_owner: Option<HeapIdentity>,
    programs: Option<jillclimb_module_owner::Registry>,
    wait_agent: Option<jillclimb_shared_wait::RegistrationOwner>,
    wait_origin: u32,
    last_wait: u32,
    jobs: jillclimb_jobs::QueueOwner,
    slots: Bound<H::HeapSlots, HeapSlot>,
    units: Bound<H::StringUnits, u16>,
    work: Work<H::HeapSlots>,
    funding: Option<Funding>,
    cursor: Cursor,
    floor: Option<Floor>,
    _marker: Marker,
}

/// Keep roots, visited edges and the eventual rewrite on one heap.
/// Abandoning the trace releases this borrow without changing any slots.
#[must_use]
pub struct HeapTrace<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    key: jillclimb_gc::TraceKey,
}

impl<H: HeapHost> HeapTrace<'_, H> {
    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        self.key.visit(id, gc, |gc| {
            let mut entry = self.heap.slot(id)?;
            entry.trace(
                id,
                id,
                gc,
                self.heap.cursor_owner,
                self.heap.cursor.last_global,
            )
        })
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        let mut rewrite = Relocation {
            heap: self.heap,
            started: false,
        };
        rewrite.heap.gc_compact(gc, budget, &mut rewrite.started)?;
        rewrite.started = false;
        Ok(())
    }
}

/// A refused loan leaves the old heap usable. After a destructive write,
/// errors and unwinds must withhold both banks until the heap is dropped.
struct Relocation<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    started: bool,
}

impl<H: HeapHost> Drop for Relocation<'_, H> {
    fn drop(&mut self) {
        if self.started {
            self.heap.cursor_owner = None;
            self.heap.slots.retire();
            self.heap.units.retire();
        }
    }
}

/// Only an owner can move the storage. The empty tail coerces to the
/// ordinary heap view without allocation or a vtable.
pub type OwnedHeap<H> = Heap<H, [(); 0]>;

impl<H: HeapHost> OwnedHeap<H> {
    pub const fn new() -> Self {
        Self {
            owner: None,
            root_table: None,
            storage_owner: None,
            cursor_owner: None,
            programs: None,
            wait_agent: None,
            wait_origin: 0,
            last_wait: 0,
            jobs: jillclimb_jobs::QueueOwner::EMPTY,
            slots: Storage::empty(),
            units: Storage::empty(),
            work: Work::new(),
            funding: None,
            cursor: Cursor {
                services: false,
                owns_tail: false,
                realm: RealmId::PRIMARY,
                last_global: None,
                primary_shadow: None,
                last_capture: None,
                slots: 0,
                replacements: 0,
                buffers: BufferOwners::Unlinked(0),
                collections: CollectionOwners::Empty,
                parameters: 0,
                last_parameter: None,
                units: 0,
                last_string: None,
                roots: StringRoots::EMPTY,
                last_template: None,
                last_registration: None,
                last_field: None,
            },
            floor: None,
            _marker: [],
        }
    }
}
impl<H: HeapHost> Heap<H> {
    /// Every native method resolving a granted root uses this heap's slots.
    pub fn bind_roots(
        &mut self,
        budget: &Budget,
        roots: jillclimb_snapshot::RootBinding<'_>,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        roots.attach(budget, &mut self.root_table)
    }

    /// Inspect an existing association without granting one to an unbound caller.
    pub fn check_roots(
        &self,
        budget: &Budget,
        roots: &jillclimb_snapshot::RootBinding<'_>,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        roots.can_attach(budget, self.root_table.as_ref())
    }

    /// Mint the identity in place. No caller can assign another heap's identity.
    pub fn identify(&mut self, owners: &'static ExtensionOwners) -> Result<(), Fault<Infallible>> {
        if self.owner.is_some() {
            return Err(Fault::InvalidState);
        }
        let serial = owners.0.issue().ok_or(Fault::Overflow)?;
        self.owner = Some(ExtensionOwner { serial });
        Ok(())
    }

    pub const fn extension_owner(&self) -> Option<ExtensionOwner> {
        self.owner
    }

    /// A traversal borrows this heap only until the next observable call.
    pub fn instance_path<'a>(
        &'a self,
        host: &'a H,
        budget: &'a mut Budget,
    ) -> Result<InstancePath<'a, H>, Fault<H::Error>> {
        Ok(InstancePath {
            heap: self,
            serial: None,
            pages: Storage::empty(),
            count: 0,
            host,
            memory: budget.reserve(host, live::MemoryBytes, 0)?,
        })
    }

    /// Domain for validating references that cross snapshot sections.
    pub fn slot_count(&self) -> Result<u32, Fault<H::Error>> {
        self.slot_count_compact().map_err(Fault::widen)
    }

    /// Count logical slots. Each subsequent access checks the host view.
    pub fn slot_count_compact(&self) -> Result<u32, Fault<Infallible>> {
        encode(self.cursor.slots)
    }

    /// Every exported cell needs a matching owner in the environment store.
    pub fn export_at(&self, index: u32) -> Result<Option<(u32, ExportId)>, Fault<H::Error>> {
        if let Entry::Export(_, cell) = self.slot(index)? {
            let cell = cell.at(index)?;
            Ok(Some((cell.owner.get(), cell.id)))
        } else {
            Ok(None)
        }
    }

    /// External class and code references to check after restoring environments.
    pub fn private_at(&self, index: u32) -> Result<Option<PrivateBinding>, Fault<H::Error>> {
        if let Entry::Private(link, _) = self.slot(index)? {
            Ok(Some(link.binding()))
        } else {
            Ok(None)
        }
    }

    pub fn object_at(&self, index: u32) -> Result<Option<ObjectKind>, Fault<H::Error>> {
        self.object_at_compact(index).map_err(Fault::widen)
    }

    /// Inspect a slot, including internal objects, during a metered scan.
    pub fn object_at_compact(&self, index: u32) -> Result<Option<ObjectKind>, Fault<Infallible>> {
        if let Entry::Object(object) = self.slot(index)? {
            Ok(Some(object.kind.declaration()))
        } else {
            Ok(None)
        }
    }
}

impl<H: HeapHost> Heap<H> {
    /// Ensure space for these many *additional* slots and UTF-16 units.
    /// Both replaced buffers remain charged until both requests have succeeded.
    pub async fn reserve(
        &mut self,
        host: &H,
        budget: &mut Budget,
        slots: usize,
        units: usize,
    ) -> Result<(), Fault<H::Error>> {
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        let GrowthPlan {
            old_bytes,
            slots,
            units,
        } = match self.plan_growth(budget, slots, units) {
            Ok(Some(plan)) => plan,
            Ok(None) => return budget.check(host),
            Err(error) => return Err(error.widen()),
        };
        // Operations that fit in existing storage may meter work separately.
        let funding = self.payer(budget)?;
        let mut guard = match budget.reserve_live(host, live::MemoryBytes, 0) {
            Ok(guard) => guard,
            Err(stop) => return Err(stop.fault()),
        };
        let mut replacement = pin!(self.replacement(host, &mut guard, slots, units)).await?;
        if let Err(error) = guard.release::<Infallible>(live::MemoryBytes, old_bytes) {
            return Err(error.widen());
        }
        self.funding = Some(funding);
        if replacement.slots.capacity() != 0 {
            core::mem::swap(&mut self.slots, &mut replacement.slots);
        }
        if replacement.units.capacity() != 0 {
            core::mem::swap(&mut self.units, &mut replacement.units);
        }
        // Retire either host buffer only after publishing both and their charge.
        guard.keep();
        drop(replacement);
        Ok(())
    }

    /// Move published objects and strings, dropping unpublished cells and
    /// slack. An embedder can hold any public handle across a host call.
    /// Those handles are conservative roots and keep their slot numbers.
    pub async fn collect(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        if self.floor.is_some() || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
        self.check_payer(budget)?;
        let old = byte_size(self.slots.capacity(), self.units.capacity())?;
        let mut guard = budget
            .reserve_live(host, live::MemoryBytes, 0)
            .map_err(Stop::fault)?;
        let mut fresh =
            pin!(self.replacement(host, &mut guard, self.cursor.slots, self.cursor.units)).await?;
        guard.release(live::MemoryBytes, old)?;
        core::mem::swap(&mut self.slots, &mut fresh.slots);
        core::mem::swap(&mut self.units, &mut fresh.units);
        self.forget_empty_payer();
        guard.keep();
        drop(fresh);
        budget.check(host)
    }

    /// Can either buffer meet the minimum saving for a trim?
    pub const fn large_arena(&self) -> bool {
        self.slots.capacity() >= MIN_TRIM_BYTES.div_ceil(size_of::<HeapSlot>())
            || self.units.capacity() >= MIN_TRIM_BYTES.div_ceil(size_of::<u16>())
    }

    /// Retire excess capacity after compaction. Each swap is independent.
    /// A tight peak budget can admit one replacement even if both won't fit.
    pub async fn trim(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        if self.floor.is_some() || self.cursor.replacements != 0 || self.has_work() {
            return Err(Fault::InvalidState);
        }
        self.check_payer(budget)?;
        for arena in [Arena::Slots, Arena::Units] {
            let (slots, units, old) = match arena {
                Arena::Slots => {
                    let count = self.slots.capacity();
                    let Some(target) = trim_target::<HeapSlot>(count, self.cursor.slots, budget)
                    else {
                        continue;
                    };
                    (target, 0, byte_size(count, 0)?)
                }
                Arena::Units => {
                    let count = self.units.capacity();
                    let Some(target) = trim_target::<u16>(count, self.cursor.units, budget) else {
                        continue;
                    };
                    (0, target, byte_size(0, count)?)
                }
            };
            let mut guard = budget
                .reserve_live(host, live::MemoryBytes, 0)
                .map_err(Stop::fault)?;
            let result = pin!(self.replacement(host, &mut guard, slots, units)).await;
            let fresh = match result {
                Ok(fresh) => fresh,
                // Only the storage request can return a host error. Drop
                // it before checking for cancellation during cleanup.
                Err(Fault::Host(error)) => {
                    drop(error);
                    drop(guard);
                    budget.check(host)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            match arena {
                Arena::Slots => guard.replace_storage(&mut self.slots, fresh.slots, old)?,
                Arena::Units => guard.replace_storage(&mut self.units, fresh.units, old)?,
            }
            self.forget_empty_payer();
            budget.check(host)?;
        }
        budget.check(host)
    }

    /// Plan both buffers against the same peak before reserving storage.
    fn plan_growth(
        &self,
        budget: &mut Budget,
        slots: usize,
        units: usize,
    ) -> Result<Option<GrowthPlan>, Fault<Infallible>> {
        let mut slots = Growth::new::<HeapSlot>(
            budget,
            self.slots.capacity(),
            self.cursor
                .slots
                .checked_add(self.cursor.replacements)
                .ok_or(Fault::Overflow)?,
            slots,
            jillclimb_string_unit::BASE,
        )?;
        let mut units = Growth::new::<u16>(
            budget,
            self.units.capacity(),
            self.cursor.units,
            units,
            u32::MAX,
        )?;
        if slots.next == 0 && units.next == 0 {
            return Ok(None);
        }
        if matches!(self.floor, Some(Floor::Reserved(_))) || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
        let old_bytes = byte_size(slots.old, units.old)?;
        if let Limit::Finite(max) = budget.policy().limit(Resource::MemoryBytes) {
            let remaining = max
                .checked_sub(budget.used(Resource::MemoryBytes))
                .ok_or(Fault::InvalidState)?;
            if byte_size(slots.next, units.next)? > remaining {
                slots.next = slots.minimum;
                units.next = units.minimum;
            } else if units.next == 0
                && let Some(available) = remaining.checked_div(size_of::<HeapSlot>())
                && let Some(doubled) = slots.old.checked_mul(2)
                && available < doubled
                && doubled <= offset(jillclimb_string_unit::BASE)?
            {
                // The general growth policy may already allow spare slots.
                // Keep room for another buffer of this size after retiring the
                // old one, unless the requested minimum itself needs more.
                slots.next = slots.minimum.max(slots.old.midpoint(available));
            }
        }
        Ok(Some(GrowthPlan {
            old_bytes,
            slots: slots.next,
            units: units.next,
        }))
    }

    /// Transient property lists can only exist inside an evaluation.
    pub const fn has_work(&self) -> bool {
        matches!(
            self.funding,
            Some(Funding {
                active: Some(_),
                ..
            })
        )
    }

    /// Rejoin heap work with the meter funding its storage.
    pub fn check_payer(&self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        self.check_funding(budget)
    }

    fn check_funding<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        if let Some(funding) = self.funding {
            funding.account.check(budget)?;
        }
        Ok(())
    }

    /// Host handles must use the payer of this exact live allocation.
    pub fn funded(&self, budget: &Budget) -> Result<FundedHeap<'_, H>, Fault<H::Error>> {
        self.check_payer(budget)?;
        let account = self.funding.as_ref().ok_or(Fault::InvalidState)?.account;
        Ok(FundedHeap {
            heap: self,
            account,
        })
    }

    /// Rejoin a movable heap and meter before replacing charged storage.
    /// Publish fresh funding only when the replacement succeeds.
    fn payer(&self, budget: &mut Budget) -> Result<Funding, Fault<H::Error>> {
        if let Some(funding) = self.funding {
            funding.account.check(budget)?;
            Ok(funding)
        } else {
            Self::new_payer(budget)
        }
    }

    fn new_payer(budget: &mut Budget) -> Result<Funding, Fault<H::Error>> {
        Ok(Funding {
            account: budget.account().ok_or(Fault::Overflow)?,
            active: None,
        })
    }

    fn key_frame(&self, budget: &mut Budget) -> Result<PendingFrame, Fault<H::Error>> {
        let serial = H::KEY_FRAMES.0.issue().ok_or(Fault::Overflow)?;
        let funding = self.payer(budget)?;
        Ok(PendingFrame(
            funding.account,
            KeyFrame {
                start: self.work.used,
                serial,
                parent: funding.active,
            },
        ))
    }

    /// Only publication yields a cursor that can release a list.
    const fn activate(&mut self, PendingFrame(account, frame): PendingFrame) -> Keys {
        self.funding = Some(Funding {
            account,
            active: Some(frame.serial.stamp()),
        });
        Keys {
            frame,
            next: frame.start,
        }
    }

    const fn forget_empty_payer(&mut self) {
        if self.slots.capacity() == 0
            && self.units.capacity() == 0
            && !self.has_work()
            && self.programs.is_none()
        {
            self.funding = None;
        }
    }

    /// Copy a trusted, pristine intrinsic graph into fresh host storage.
    /// Expose this only on a sealed template. The template owner must also
    /// account for the original bootstrap work using the receiving policy.
    pub async fn duplicate(
        &self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<OwnedHeap<H>, Fault<H::Error>> {
        if self.floor.is_some()
            || self.has_work()
            || self.programs.is_some()
            || self.jobs.bound()
            || !matches!(self.cursor.collections, CollectionOwners::Empty)
            || self.cursor.services
            || !matches!(self.cursor.buffers, BufferOwners::Unlinked(0))
        {
            return Err(Fault::InvalidState);
        }
        let slots = self.slots.capacity();
        let units = self.units.capacity();
        if self.cursor.slots > slots || self.cursor.units > units {
            return Err(Fault::Capacity);
        }
        let mut guard = budget.reserve(host, live::MemoryBytes, 0)?;
        let mut fresh = pin!(self.replacement(host, &mut guard, slots, units)).await?;
        let cursor_owner = match self.cursor_owner {
            Some(arena) => Some(HeapIdentity(arena.0.renew().ok_or(Fault::Overflow)?)),
            None => None,
        };
        // Secondary realms and owned captures can extend beyond the primary template prefix.
        if self.has_secondary() || (cursor_owner.is_some() && self.cursor.slots != 0) {
            let owner = cursor_owner.ok_or(Fault::InvalidState)?;
            let count = if self.has_secondary() || self.cursor.owns_tail {
                self.cursor.slots
            } else {
                let prefix = Intrinsic::ALL
                    .len()
                    .checked_add(WellKnownSymbol::ALL.len())
                    .ok_or(Fault::Overflow)?;
                prefix.min(self.cursor.slots)
            };
            let rows = fresh
                .slots
                .write()?
                .get_mut(..count)
                .ok_or(Fault::Capacity)?;
            for (index, row) in rows.iter_mut().enumerate() {
                guard.check(host)?;
                if let Entry::BoundReceiver { place, .. }
                | Entry::Export(place, _)
                | Entry::Namespace(place, _)
                | Entry::BoundArgument(place, _)
                | Entry::JointItem(_, _, place)
                | Entry::ForInKey(_, _, place)
                | Entry::ForIn(_, _, ParkedToken { place, .. })
                | Entry::Argument {
                    token: ParkedToken { place, .. },
                    ..
                } = &mut row.0
                {
                    place.check(encode(index)?, self.cursor_owner)?;
                    place.owner = owner;
                } else if let Entry::Resource { arena, link, .. }
                | Entry::FinalizationCell { arena, link, .. } = &mut row.0
                {
                    if Some(*arena) != self.cursor_owner || link.slot().get() != encode(index)? {
                        return Err(Fault::InvalidState);
                    }
                    *arena = owner;
                } else if let Entry::Parameter(cell) = &mut row.0 {
                    cell.check(encode(index)?, self.cursor_owner)?;
                    cell.arena = owner;
                } else if let Entry::Object(object) = &mut row.0 {
                    object.check_function(self.cursor_owner)?;
                    object.kind.place_host(owner.0);
                } else if let Entry::VacantRoot(vacancy) = row.0 {
                    let slot = encode(index)?;
                    vacancy.check(self.cursor_owner, slot)?;
                    row.0 = Entry::VacantRoot(RootVacancy::new(owner, slot));
                }
                if let Entry::Realm(link) = row.0 {
                    let (realm, scope) =
                        link.resolve(self.cursor_owner, self.cursor.last_global, encode(index)?)?;
                    row.0 = Entry::Realm(GlobalLink::committed(owner, realm, scope));
                }
            }
        }
        let funding = if slots == 0 && units == 0 {
            None
        } else {
            Some(Self::new_payer(&mut guard)?)
        };
        guard.keep();
        Ok(OwnedHeap {
            root_table: None,
            storage_owner: cursor_owner,
            cursor_owner,
            programs: None,
            wait_agent: None,
            wait_origin: 0,
            last_wait: 0,
            jobs: jillclimb_jobs::QueueOwner::EMPTY,
            owner: None,
            slots: fresh.slots,
            units: fresh.units,
            work: Work::new(),
            funding,
            cursor: self.cursor,
            floor: None,
            _marker: [],
        })
    }

    async fn replacement(
        &self,
        host: &H,
        guard: &mut Reservation<'_>,
        slots: usize,
        units: usize,
    ) -> Result<Replacement<H>, Fault<H::Error>> {
        // Check the combined peak before invoking either host service.
        let bytes = match byte_size::<Infallible>(slots, units) {
            Ok(bytes) => bytes,
            Err(error) => return Err(error.widen()),
        };
        if let Err(error) = guard.growth::<u8, Infallible>(0, bytes, usize::MAX) {
            return Err(error.widen());
        }
        let slots = if slots == 0 {
            Storage::empty()
        } else {
            let buffer =
                match pin!(guard.extend_storage(host, slots, || host.heap_slots(slots))).await {
                    Ok(buffer) => buffer,
                    Err(error) => return Err(error),
                };
            let mut fresh = Bound::bind(host, guard, buffer, slots)?;
            pin!(fresh.copy_prefix_from(host, guard, &self.slots, self.cursor.slots)).await?;
            fresh
        };
        let units = if units == 0 {
            Storage::empty()
        } else {
            let buffer =
                match pin!(guard.extend_storage(host, units, || host.string_units(units))).await {
                    Ok(buffer) => buffer,
                    Err(error) => return Err(error),
                };
            let mut fresh = Bound::bind(host, guard, buffer, units)?;
            pin!(fresh.copy_prefix_from(host, guard, &self.units, self.cursor.units)).await?;
            fresh
        };
        if let Err(stop) = guard.poll(host) {
            return Err(stop.fault());
        }
        Ok(Replacement { slots, units })
    }

    /// Start a transaction on unpublished slots in pre-reserved capacity.
    /// Only new objects can be mutated until commit or rollback.
    pub const fn batch(&mut self) -> Batch<'_, H> {
        let cursor = self.cursor;
        let floor = self.floor.replace(Floor::Reserved(cursor.slots));
        Batch {
            heap: self,
            cursor,
            floor,
        }
    }

    /// An isolated edit may grow the heap as it discovers new writes.
    /// All live slots must be in the prefix that replacement copies.
    /// A nested reserved batch still forbids growth until it finishes.
    pub const fn prefix_batch(&mut self) -> Result<Batch<'_, H>, Fault<H::Error>> {
        if self.floor.is_some() || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
        let cursor = self.cursor;
        self.floor = Some(Floor::Prefix(cursor.slots));
        Ok(Batch {
            heap: self,
            cursor,
            floor: None,
        })
    }

    /// Start declaration staging at the published heap cursor. An enclosing
    /// batch could otherwise roll back committed links on the global.
    pub fn global_batch(&mut self) -> Result<GlobalBatch<'_, H>, Fault<H::Error>> {
        let id = self.intrinsic(Intrinsic::Global)?;
        let global = self.object(id)?;
        if self.floor.is_some() || !matches!(global.kind, ObjectKind::Ordinary) {
            return Err(Fault::InvalidState);
        }
        Ok(GlobalBatch {
            batch: self.batch(),
            id,
            global,
        })
    }

    fn slots<E>(&self) -> Result<&[HeapSlot], Fault<E>> {
        let all: &[HeapSlot] = self.slots.read()?;
        all.get(..self.cursor.slots).ok_or(Fault::Capacity)
    }

    fn units<E>(&self) -> Result<&[u16], Fault<E>> {
        let all: &[u16] = self.units.read()?;
        all.get(..self.cursor.units).ok_or(Fault::Capacity)
    }

    fn slot<E>(&self, index: u32) -> Result<Entry, Fault<E>> {
        let slot = self
            .slots()?
            .get(offset(index)?)
            .ok_or(Fault::InvalidState)?;
        slot.check_index(index, self.cursor_owner)?;
        Ok(slot.0)
    }

    /// Other stores cannot roll published references back when a heap batch reuses slots.
    const fn require_published(&self) -> Result<(), Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    const fn writable(&self, index: usize) -> Result<(), Fault<H::Error>> {
        self.writable_from(index, self.floor)
    }

    const fn writable_from(
        &self,
        index: usize,
        floor: Option<Floor>,
    ) -> Result<(), Fault<H::Error>> {
        let start = match floor {
            Some(Floor::Reserved(start) | Floor::Prefix(start)) => start,
            None => 0,
        };
        if index < start || index >= self.cursor.slots {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn slot_mut(&mut self, index: usize) -> Result<&mut Entry, Fault<H::Error>> {
        self.writable(index)?;
        let all = self.slots.write()?;
        let slot = all.get_mut(index).ok_or(Fault::Capacity)?;
        slot.check_index(encode(index)?, self.cursor_owner)?;
        Ok(&mut slot.0)
    }

    /// The high end of the buffer may hold unpublished global replacements.
    fn available_slots<E>(&mut self) -> Result<&mut [HeapSlot], Fault<E>> {
        let slots = self.slots.write()?;
        let end = slots
            .len()
            .checked_sub(self.cursor.replacements)
            .ok_or(Fault::Capacity)?;
        slots.get_mut(..end).ok_or(Fault::Capacity)
    }

    fn push(
        &mut self,
        host: &H,
        budget: &mut Budget,
        entry: Entry,
    ) -> Result<u32, Fault<H::Error>> {
        self.append_slot(host, budget, entry).map_err(Fault::widen)
    }

    /// Publish one reserved slot after checking its current mutable view.
    /// Publication itself cannot return a host allocation error.
    fn append_slot(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        mut entry: Entry,
    ) -> Result<u32, Fault<Infallible>> {
        let index = self.cursor.slots;
        let id = encode(index)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let (old, tail) = slots.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
        let slot = tail.first_mut().ok_or(Fault::Capacity)?;
        budget.poll(host).map_err(Stop::fault)?;
        if let Entry::String { index, .. } = &entry {
            HeapSlot::link_string(old, index, StringId::new(id))?;
        }
        if let Entry::Property(p) = &mut entry {
            p.rebuild_run(old, id)?;
        }
        slot.0 = entry;
        if let Entry::RegisteredSymbol(id, ..) = entry {
            self.cursor.last_registration = Some(id);
        }
        if let Entry::Object(object) = entry {
            if matches!(object.kind, ObjectKind::Proxy { .. }) {
                self.cursor.capture(object.id);
            } else if let ObjectKind::Function {
                home: Some(home), ..
            } = object.kind
            {
                self.cursor.capture(home);
            }
        }
        self.cursor.slots = next;
        Ok(id)
    }

    pub fn initialize_roots(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        if self.cursor.slots != 0 {
            return Err(Fault::InvalidState);
        }
        let n = Intrinsic::ALL
            .len()
            .checked_add(WellKnownSymbol::ALL.len())
            .ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::Fuel, n)?;
        let owner = self.identify_cursors()?;
        let roots = self.slots.write()?.get_mut(..n).ok_or(Fault::Capacity)?;
        budget.check(host)?;
        for (root, index) in roots.iter_mut().zip(0..n) {
            root.0 = Entry::VacantRoot(RootVacancy::new(owner, encode(index)?));
        }
        self.cursor.slots = n;
        Ok(())
    }

    pub fn install_intrinsic(
        &mut self,
        name: Intrinsic,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        if matches!(name, Intrinsic::Intl | Intrinsic::RegExp) {
            return Err(Fault::InvalidState);
        }
        let realm = self.realm();
        self.writable(root_index(realm, name)?)?;
        self.writable(offset(id.index())?)?;
        publish_original(self.slots.write()?, self.cursor_owner, realm, name, id)
    }

    /// Publish a fresh callable and its original root together. No existing
    /// object changes its callability, even if bootstrap is interrupted.
    pub fn install_builtin(
        &mut self,
        host: &H,
        budget: &mut Budget,
        function: OriginalFunction,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let name = function.name();
        self.check_payer(budget)?;
        budget.check(host)?;
        let realm = self.realm();
        let root = root_index(realm, name)?;
        self.writable(root)?;
        // Reject duplicate claims before spending fuel or borrowing mutable
        // storage. Publication must confirm this root is still vacant.
        self.slots()?
            .get(root)
            .ok_or(Fault::Capacity)?
            .vacancy(self.cursor_owner, root)?;
        if name == Intrinsic::RegExp {
            // RegExp also owns the realm's match history.
            return self.install_regexp(host, budget, prototype);
        }
        let mut batch = self.batch();
        let kind = ObjectKind::Builtin(function.builtin());
        let id = batch.insert_object(host, budget, kind, prototype)?;
        let slots = batch.heap.slots.write();
        budget.check(host)?;
        let slots = slots?;
        // Host storage can change on the publication loan.
        let Some(HeapSlot(Entry::Object(object))) = slots.get(offset(id.index())?) else {
            return Err(Fault::InvalidState);
        };
        if object.kind != kind {
            return Err(Fault::InvalidState);
        }
        publish_original(slots, batch.heap.cursor_owner, realm, name, id)?;
        batch.commit();
        Ok(id)
    }

    /// Publish the realm's Intl object with its own adjacent, unregistered
    /// symbol. A caller cannot choose another realm's captured fallback.
    pub fn install_intl(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        let realm = self.realm();
        let index = root_index(realm, Intrinsic::Intl)?;
        self.writable(index)?;
        let parent = self.intrinsic(Intrinsic::ObjectPrototype)?;
        let mut batch = self.batch();
        let name = batch.intern_str(host, budget, INTL_FALLBACK)?;
        let fallback = batch.create_symbol(host, budget, Some(name))?;
        let kind = ObjectKind::Intl { fallback };
        let id = batch.insert_object(host, budget, kind, Some(parent))?;
        // Check the pair and the vacant root on the view that publishes them.
        let arena = batch.heap.cursor_owner;
        let slots = batch.available_slots()?;
        let [root, symbol, owner] = slots
            .get_disjoint_mut([index, offset(fallback.index())?, offset(id.index())?])
            .map_err(|_| Fault::Capacity)?;
        let owner = owner.object_mut(id)?;
        root.vacancy(arena, index)?;
        if !matches!(symbol.0, Entry::Symbol(id, Some(text)) if id == fallback && text == name)
            || owner.realm != realm
            || owner.kind != kind
        {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        let original = owner
            .claim_original(realm, Intrinsic::Intl)
            .ok_or(Fault::InvalidState)?;
        root.0 = Entry::Root(original.id.index());
        batch.commit();
        Ok(())
    }

    /// Publish a unique symbol and its canonical description with the root.
    /// Neither registry entries nor symbols from another heap can be supplied.
    pub fn create_well_known(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: WellKnownSymbol,
    ) -> Result<SymbolId, Fault<H::Error>> {
        let index = symbol_index(name)?;
        self.writable(index)?;
        let mut batch = self.batch();
        let description = batch.intern_str(host, budget, name.description())?;
        let symbol = batch.create_symbol(host, budget, Some(description))?;
        // The enclosing rollback floor was checked before staging. Recheck
        // both slots in the host's final writable view before publication.
        let slots = batch.heap.slots.write()?;
        let [root, issued] = slots
            .get_disjoint_mut([index, offset(symbol.index())?])
            .map_err(|_| Fault::Capacity)?;
        if !matches!(issued.0, Entry::Symbol(id, Some(text)) if id == symbol && text == description)
        {
            return Err(Fault::InvalidState);
        }
        root.vacancy(batch.heap.cursor_owner, index)?;
        budget.check(host)?;
        issued.0 = Entry::WellKnown {
            name,
            id: symbol,
            description,
        };
        root.0 = Entry::Root(symbol.index());
        batch.commit();
        Ok(symbol)
    }

    pub fn intrinsic(&self, name: Intrinsic) -> Result<ObjectId, Fault<H::Error>> {
        self.intrinsic_in(self.realm(), name)
    }

    /// Original objects follow the executing function's realm. Well-known
    /// symbols and the symbol registry belong to the entire instance.
    pub fn intrinsic_in(
        &self,
        realm: RealmId,
        name: Intrinsic,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.global_scope(realm)?;
        let slots = self.slots()?;
        let Some(id) = intrinsic_id(slots, realm, name)? else {
            return Err(Fault::InvalidState);
        };
        let Some(HeapSlot(Entry::Object(object))) = slots.get(offset(*id)?) else {
            return Err(Fault::InvalidState);
        };
        if object.id.index() != *id
            || object.realm != realm
            || object.prototype.flags().role != ObjectRole::Original(name)
        {
            return Err(Fault::InvalidState);
        }
        Ok(object.id)
    }

    pub const fn realm(&self) -> RealmId {
        self.cursor.realm
    }

    pub fn realm_of(&self, object: ObjectId) -> Result<RealmId, Fault<H::Error>> {
        Ok(self.object(object)?.realm)
    }

    /// The primary realm starts at index zero in both stores. Every
    /// additional table immediately follows its global environment link.
    pub fn global_scope(&self, realm: RealmId) -> Result<u32, Fault<H::Error>> {
        let Some(index) = realm.index().checked_sub(1) else {
            return Ok(0);
        };
        let Entry::Realm(link) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        let (_, scope) = link.resolve(self.cursor_owner, self.cursor.last_global, index)?;
        Ok(scope.get())
    }

    pub const fn has_secondary(&self) -> bool {
        self.cursor.last_global.is_some()
    }

    /// Link every restored intrinsic table back to its global scope.
    pub fn global_at(&self, index: u32) -> Result<Option<(RealmId, u32)>, Fault<H::Error>> {
        if let Entry::Realm(link) = self.slot(index)? {
            let (realm, scope) = link.resolve(self.cursor_owner, self.cursor.last_global, index)?;
            return Ok(Some((realm, scope.get())));
        }
        Ok(None)
    }

    pub fn enter_realm(&mut self, realm: RealmId) -> Result<(), Fault<H::Error>> {
        self.global_scope(realm)?;
        self.cursor.realm = realm;
        Ok(())
    }

    pub fn well_known(&self, name: WellKnownSymbol) -> Result<SymbolId, Fault<H::Error>> {
        let slots = self.slots()?;
        let Some(HeapSlot(Entry::Root(index))) = slots.get(saved_symbol_index(slots, name)?) else {
            return Err(Fault::InvalidState);
        };
        let Some(HeapSlot(Entry::WellKnown {
            name: issued, id, ..
        })) = slots.get(offset(*index)?)
        else {
            return Err(Fault::InvalidState);
        };
        if *issued != name || id.index() != *index {
            return Err(Fault::InvalidState);
        }
        Ok(*id)
    }

    pub fn create_symbol(
        &mut self,
        host: &H,
        budget: &mut Budget,
        description: Option<StringId>,
    ) -> Result<SymbolId, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(id) = description {
            self.string(id)?;
        }
        let id = SymbolId::new(self.slot_count()?);
        self.push(host, budget, Entry::Symbol(id, description))?;
        Ok(id)
    }

    pub fn symbol(&self, id: SymbolId) -> Result<Option<StringId>, Fault<H::Error>> {
        Ok(match self.read_symbol(id)? {
            Symbol::Unique(description) => description,
            Symbol::Registered(key) => Some(key),
        })
    }

    pub fn symbol_key(&self, id: SymbolId) -> Result<Option<StringId>, Fault<H::Error>> {
        Ok(match self.read_symbol(id)? {
            Symbol::Unique(_) => None,
            Symbol::Registered(key) => Some(key),
        })
    }

    fn read_symbol<E>(&self, id: SymbolId) -> Result<Symbol, Fault<E>> {
        let slot = self.slot(id.index())?;
        if let Entry::Symbol(_, description) = slot {
            return Ok(Symbol::Unique(description));
        }
        if let Entry::WellKnown { description, .. } = slot {
            return Ok(Symbol::Unique(Some(description)));
        }
        if let Entry::RegisteredSymbol(_, key, ..) = slot {
            return Ok(Symbol::Registered(key));
        }
        Err(Fault::InvalidState)
    }

    /// The global symbol registry is private to this running instance.
    pub fn registered_symbol(
        &mut self,
        host: &H,
        budget: &mut Budget,
        key: StringId,
    ) -> Result<SymbolId, Fault<H::Error>> {
        self.check_payer(budget)?;
        if let Some(symbol) = self.find_registered_symbol(host, budget, key)? {
            return Ok(symbol);
        }
        let id = SymbolId::new(self.slot_count()?);
        self.push(
            host,
            budget,
            Entry::RegisteredSymbol(id, key, self.cursor.last_registration, Proof::default()),
        )?;
        Ok(id)
    }

    pub fn find_registered_symbol(
        &self,
        host: &H,
        budget: &mut Budget,
        key: StringId,
    ) -> Result<Option<SymbolId>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.string(key)?;
        // A registration can only name an already interned string. Restore
        // validates in that same order and rollback discards a whole suffix.
        // Implicit single-unit strings have no heap slot to start from.
        let start = if key.index() < jillclimb_string_unit::BASE {
            offset::<H::Error>(key.index())?
        } else {
            0
        };
        let slots = self.slots()?;
        let candidates = slots.get(start..).ok_or(Fault::<H::Error>::InvalidState)?;
        // A lost entry must never allow a second registration. Check
        // continuity even if the host displaced it before this suffix.
        let first = encode::<H::Error>(start)?;
        let visible = |id: &SymbolId| id.index() >= first;
        let mut last = None;
        for (index, slot) in (start..slots.len()).zip(candidates) {
            budget.charge(host, Resource::Fuel, 1)?;
            if let Entry::RegisteredSymbol(id, name, previous, _) = slot.0 {
                slot.check_index(encode::<H::Error>(index)?, self.cursor_owner)?;
                if previous.filter(visible) != last {
                    return Err(Fault::InvalidState);
                }
                if name == key {
                    return Ok(Some(id));
                }
                last = Some(id);
            }
        }
        if last != self.cursor.last_registration.filter(visible) {
            return Err(Fault::InvalidState);
        }
        Ok(None)
    }

    /// `CanBeHeldWeakly` includes well-known symbols but excludes the
    /// registered symbols produced by `Symbol.for`.
    pub fn weak_target(&self, value: Value) -> Result<Option<Target>, Fault<H::Error>> {
        match value {
            Value::Object(id) => {
                self.object(id)?;
                Ok(Some(Target::Object(id)))
            }
            Value::Symbol(id) if self.symbol_key(id)?.is_none() => Ok(Some(Target::Symbol(id))),
            Value::Symbol(_)
            | Value::Undefined
            | Value::Null
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::BigInt(_) => Ok(None),
        }
    }

    /// Keep the receiver and its payer together for one registry operation.
    pub fn registry<'a>(
        &'a mut self,
        budget: &'a mut Budget,
        owner: ObjectId,
    ) -> Result<Option<Registry<'a, H>>, Fault<H::Error>> {
        self.funded(budget)?;
        let object = self.object(owner)?;
        let ObjectKind::FinalizationRegistry { cleanup } = object.kind else {
            return Ok(None);
        };
        Ok(Some(Registry {
            cleanup,
            budget,
            last: object.cell_head()?,
            heap: self,
            owner,
        }))
    }

    pub fn strings(&self) -> Result<Strings<'_>, Fault<H::Error>> {
        self.string_view()
    }

    fn string_view<E>(&self) -> Result<Strings<'_>, Fault<E>> {
        Ok(Strings {
            slots: self.slots()?,
            units: self.units()?,
            owner: self.cursor_owner.as_ref(),
            last: self.cursor.last_string,
            roots: self.cursor.roots,
        })
    }

    pub fn string(&self, id: StringId) -> Result<&[u16], Fault<H::Error>> {
        self.strings()?.get(id).ok_or(Fault::InvalidState)
    }

    pub fn find(
        &self,
        host: &H,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<Option<StringId>, Fault<H::Error>> {
        let strings = self.strings()?;
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        match strings.placement(host, budget, None, units) {
            Ok(Placement::Existing(id)) => Ok(Some(id)),
            Ok(Placement::Vacant(_)) => Ok(None),
            Err(error) => Err(error.widen()),
        }
    }

    /// Read published strings while building a string in unpublished space.
    /// The writer returns the length used and meters any additional work.
    pub fn create_string(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capacity: usize,
        write: impl FnOnce(Strings<'_>, &mut [u16], &mut Budget) -> Result<usize, Fault<H::Error>>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.write_string(host, budget, None, capacity, write)
    }

    /// Require exact output from a measured producer. Preserve the scratch
    /// reservation charge and poll points without exposing discarded units
    /// or trusting a length reported by the producer.
    pub fn create_exact_string(
        &mut self,
        host: &H,
        budget: &mut Budget,
        len: usize,
        write: impl FnOnce(Strings<'_>, &mut UnitWriter<'_>, &mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.generate_string(host, budget, None, len, |strings, output, budget| {
            for part in output.0.chunks(STRING_CHUNK) {
                budget
                    .spend(host, Resource::Fuel, part.len())
                    .map_err(Stop::fault)?;
            }
            write(strings, output, budget)
        })
    }

    /// Build an exact-size string without publishing a partial result when
    /// clearing, rendering, or interning it needs more execution credit.
    pub async fn create_string_async(
        &mut self,
        host: &H,
        budget: &mut Budget,
        len: usize,
        source: impl Render<H>,
    ) -> Result<StringId, Fault<H::Error>> {
        let (strings, dest) = self
            .string_space(host, budget, Suffix::Copy, len)
            .map_err(Fault::widen)?;
        for chunk in dest.chunks_mut(STRING_CHUNK) {
            budget.charge_fuel(host, chunk.len()).await?;
            chunk.fill(0);
        }
        if pin!(source.render(host, budget, strings, Some(dest))).await? != len {
            return Err(Fault::InvalidState);
        }
        let placement = pin!(strings.placement_funded(host, budget, dest)).await?;
        self.finish_funded(host, budget, len, placement)
    }

    /// A write-only producer must fill the entire reservation. Unlike
    /// Render, it cannot observe discarded writes, so no clearing pass
    /// or extra per-unit charge is needed before it starts.
    pub async fn generate_string_funded(
        &mut self,
        host: &H,
        budget: &mut Budget,
        len: usize,
        source: impl Generate<H>,
    ) -> Result<StringId, Fault<H::Error>> {
        let (strings, dest) = self
            .string_space(host, budget, Suffix::Copy, len)
            .map_err(Fault::widen)?;
        let mut output = UnitWriter(dest);
        pin!(source.generate(host, budget, strings, &mut output)).await?;
        if output.remaining() != 0 {
            return Err(Fault::InvalidState);
        }
        let placement = pin!(strings.placement_funded(host, budget, dest)).await?;
        self.finish_funded(host, budget, len, placement)
    }

    fn finish_funded(
        &mut self,
        host: &H,
        budget: &mut Budget,
        len: usize,
        placement: Placement,
    ) -> Result<StringId, Fault<H::Error>> {
        budget.check(host)?;
        match placement {
            Placement::Existing(id) => Ok(id),
            Placement::Vacant(index) => self
                .publish_string(host, budget, self.cursor.units, len, index)
                .map_err(Fault::widen),
        }
    }

    /// Generate a complete suffix without exposing discarded writes. Reserve
    /// `capacity` units for the suffix plus any prefix that cannot be shared.
    /// The producer meters its work and cannot read or skip a destination.
    pub fn generate_string(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prefix: Option<StringId>,
        capacity: usize,
        write: impl FnOnce(Strings<'_>, &mut UnitWriter<'_>, &mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.build_string(
            host,
            budget,
            prefix.map_or(Suffix::Copy, Suffix::Append),
            capacity,
            |strings, dest, budget| {
                let mut output = UnitWriter(dest);
                write(strings, &mut output, budget)?;
                if output.remaining() != 0 {
                    return Err(Fault::InvalidState);
                }
                Ok(dest.len())
            },
        )
    }

    /// Borrow one checked view. Clear the whole suffix before handing
    /// scratch space to a caller that could read discarded writes.
    fn string_space(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        suffix: Suffix,
        capacity: usize,
    ) -> Result<(Strings<'_>, &mut [u16]), Fault<Infallible>> {
        // The producer receives only the unsized borrow, so this payer
        // stays bound through rendering, suspension and publication.
        self.check_funding(budget)?;
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let slots: &[HeapSlot] = self.slots.read()?;
        let slots = slots.get(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let units: &mut [u16] = self.units.write()?;
        let (units, tail) = units
            .split_at_mut_checked(self.cursor.units)
            .ok_or(Fault::Capacity)?;
        let tail = tail.get_mut(..capacity).ok_or(Fault::Capacity)?;
        if matches!(suffix, Suffix::Scratch(_)) {
            for part in tail.chunks_mut(STRING_CHUNK) {
                budget
                    .spend(host, Resource::Fuel, part.len())
                    .map_err(Stop::fault)?;
                part.fill(0);
            }
        }
        let strings = Strings {
            slots,
            units,
            owner: self.cursor_owner.as_ref(),
            last: self.cursor.last_string,
            roots: self.cursor.roots,
        };
        Ok((strings, tail))
    }

    /// Optionally share the last stored string as an immutable prefix. The
    /// reservation and writer cover only the unpublished suffix.
    pub fn write_string(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prefix: Option<StringId>,
        capacity: usize,
        write: impl FnOnce(Strings<'_>, &mut [u16], &mut Budget) -> Result<usize, Fault<H::Error>>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.build_string(host, budget, Suffix::Scratch(prefix), capacity, write)
    }

    fn build_string(
        &mut self,
        host: &H,
        budget: &mut Budget,
        suffix: Suffix,
        capacity: usize,
        write: impl FnOnce(Strings<'_>, &mut [u16], &mut Budget) -> Result<usize, Fault<H::Error>>,
    ) -> Result<StringId, Fault<H::Error>> {
        let mut start = self.cursor.units;
        let (strings, tail) = match self.string_space(host, budget, suffix, capacity) {
            Ok(space) => space,
            Err(error) => return Err(error.widen()),
        };
        let mut copied = &[][..];
        let head = match suffix {
            Suffix::Append(id) if !strings.can_extend(id) => {
                // Even the newest slot can be a view into older storage.
                // Copy its prefix only when interning produces a new key.
                let Some(head) = strings.stored(id) else {
                    return Err(Fault::InvalidState);
                };
                copied = head.units;
                Some(head)
            }
            Suffix::Scratch(Some(id)) | Suffix::Append(id) => {
                let Some(head) = strings.prefix(id) else {
                    return Err(Fault::InvalidState);
                };
                start = head.start;
                Some(head)
            }
            Suffix::Scratch(None) | Suffix::Copy => None,
        };
        let Some((dest, tail)) = tail.split_at_mut_checked(copied.len()) else {
            return Err(Fault::Capacity);
        };
        let len = write(strings, tail, budget)?;
        let Some(text) = tail.get(..len) else {
            return Err(Fault::Capacity);
        };
        let placement = match strings.placement(host, budget, head, text) {
            Ok(value) => value,
            Err(error) => return Err(error.widen()),
        };
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        match placement {
            Placement::Existing(id) => Ok(id),
            Placement::Vacant(index) => {
                let Some(len) = copied.len().checked_add(len) else {
                    return Err(Fault::Overflow);
                };
                // Older prefixes need contiguous storage only for a new key.
                // Export it as a full string, never as a shared extension.
                if !copied.is_empty()
                    && let Err(error) = copy(host, budget, copied, dest)
                {
                    return Err(error);
                }
                self.publish_string(host, budget, start, len, index)
                    .map_err(Fault::widen)
            }
        }
    }

    /// Append the root for a vacant key. When sharing a prefix, only the
    /// suffix advances the published unit extent.
    fn publish_string(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: usize,
        len: usize,
        index: Vacancy,
    ) -> Result<StringId, Fault<Infallible>> {
        let end = self.cursor.units.checked_add(len).ok_or(Fault::Overflow)?;
        let mut roots = self.cursor.roots;
        let (index, root) = roots
            .bind(
                StringId::new(encode(self.cursor.slots)?),
                index,
                len,
                end.checked_sub(start).ok_or(Fault::InvalidState)?,
            )
            .ok_or(Fault::Overflow)?;
        let entry = Entry::String {
            slot: root.id().index(),
            validated: Validation::default(),
            start: encode(start)?,
            end: encode(end)?,
            index,
        };
        let id = StringId::new(self.append_slot(host, budget, entry)?);
        self.cursor.last_string = Some(root);
        self.cursor.roots = roots;
        self.cursor.units = end;
        Ok(id)
    }

    /// Intern a substring in one reserved slot. Immutable units can be
    /// shared even when slicing a view of another string.
    pub async fn intern_slice(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: StringId,
        range: Range<usize>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        let strings = self.strings()?;
        let text = strings
            .get(source)
            .and_then(|units| units.get(range.clone()))
            .ok_or(Fault::InvalidState)?;
        if text.is_empty() {
            // An empty slice is an ordinary stored empty string, not a view.
            budget.charge_fuel(host, 1).await?;
        }
        let placement = pin!(strings.placement_funded(host, budget, text)).await?;
        if text.is_empty() {
            return self.finish_funded(host, budget, 0, placement);
        }
        let index = match placement {
            Placement::Existing(id) => return Ok(id),
            Placement::Vacant(index) => index,
        };
        let Entry::String { start, .. } = self.slot(source.index())? else {
            return Err(Fault::InvalidState);
        };
        let mut roots = self.cursor.roots;
        let (index, root) = roots
            .bind(
                StringId::new(encode(self.cursor.slots)?),
                index,
                0,
                range.len(),
            )
            .ok_or(Fault::Overflow)?;
        let entry = Entry::String {
            slot: root.id().index(),
            validated: Validation::default(),
            start: start
                .checked_add(encode(range.start)?)
                .ok_or(Fault::Overflow)?,
            end: start
                .checked_add(encode(range.end)?)
                .ok_or(Fault::Overflow)?,
            index,
        };
        let id = StringId::new(self.push(host, budget, entry)?);
        self.cursor.last_string = Some(root);
        self.cursor.roots = roots;
        Ok(id)
    }

    /// Match the supplied units before copying. Except for immediate
    /// one-unit strings, even a match requires a checked reservation.
    pub fn intern(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<StringId, Fault<H::Error>> {
        self.place_units(cancel, budget, units)
            .map_err(Fault::widen)
    }

    fn place_units(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<StringId, Fault<Infallible>> {
        if let [unit] = units {
            budget
                .spend(cancel, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            return Ok(jillclimb_string_unit::id(*unit));
        }
        let start = self.cursor.units;
        let (strings, dest) = self.string_space(cancel, budget, Suffix::Copy, units.len())?;
        let placement = strings.placement(cancel, budget, None, units)?;
        if matches!(placement, Placement::Vacant(_)) {
            copy(cancel, budget, units, dest)?;
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        match placement {
            Placement::Existing(id) => Ok(id),
            Placement::Vacant(index) => {
                self.publish_string(cancel, budget, start, units.len(), index)
            }
        }
    }

    /// Copy a declared number of UTF-16 units into reserved storage.
    pub fn intern_iter(
        &mut self,
        host: &H,
        budget: &mut Budget,
        mut units: impl ExactSizeIterator<Item = u16>,
    ) -> Result<StringId, Fault<H::Error>> {
        let size = declared_units(&units)?;
        self.build_string(host, budget, Suffix::Copy, size, |_, dest, budget| {
            for slot in dest.iter_mut() {
                budget.charge(host, Resource::Fuel, 1)?;
                *slot = units.next().ok_or(Fault::InvalidState)?;
            }
            if units.next().is_some() {
                return Err(Fault::InvalidState);
            }
            Ok(dest.len())
        })
    }

    /// Look up a declaration before copying it into pre-reserved storage.
    /// A fresh view must still establish the insertion point after a miss.
    pub fn intern_literal(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        text: EncodedUnits<'_>,
    ) -> Result<StringId, Fault<Infallible>> {
        budget.status()?;
        self.check_funding(budget)?;
        let strings = self.string_view()?;
        let len = text.units().len();
        if len == 1 {
            return strings
                .find_iter(cancel, budget, text.units())?
                .ok_or(Fault::InvalidState);
        }
        budget.poll(cancel).map_err(Stop::fault)?;
        let root = if len <= strings.units.len() {
            strings.roots
        } else {
            StringRoots::EMPTY
        };
        let probe = Index::probe(
            text,
            root,
            |id| strings.indexed(id),
            |n| budget.spend(cancel, Resource::Fuel, n).map_err(Stop::fault),
        )?;
        budget.poll(cancel).map_err(Stop::fault)?;
        let spelling = match probe {
            Probe::Existing(id) => return Ok(id),
            Probe::Copy(spelling) => spelling,
        };
        let start = self.cursor.units;
        let (strings, tail) = self.string_space(cancel, budget, Suffix::Copy, len)?;
        let placement = spelling.stage(
            tail,
            strings.roots,
            |id| strings.indexed(id),
            |n| budget.spend(cancel, Resource::Fuel, n).map_err(Stop::fault),
        )?;
        budget.poll(cancel).map_err(Stop::fault)?;
        match placement {
            Placement::Existing(id) => Ok(id),
            Placement::Vacant(index) => self.publish_string(cancel, budget, start, len, index),
        }
    }

    /// UTF-8 byte length bounds the required UTF-16 capacity.
    pub fn intern_str(
        &mut self,
        host: &H,
        budget: &mut Budget,
        text: &str,
    ) -> Result<StringId, Fault<H::Error>> {
        let size = text.len();
        self.build_string(host, budget, Suffix::Copy, size, |_, dest, budget| {
            let mut written = 0usize;
            for unit in text.encode_utf16() {
                budget.charge(host, Resource::Fuel, 1)?;
                *dest.get_mut(written).ok_or(Fault::Capacity)? = unit;
                written = written.checked_add(1).ok_or(Fault::Overflow)?;
            }
            Ok(written)
        })
    }

    pub fn intern_index(
        &mut self,
        host: &H,
        budget: &mut Budget,
        index: u32,
    ) -> Result<StringId, Fault<H::Error>> {
        let mut buffer = [0u16; 20];
        let text = index_units(offset(index)?, &mut buffer).ok_or(Fault::Overflow)?;
        self.intern(host, budget, text)
    }

    pub fn find_index(
        &self,
        host: &H,
        budget: &mut Budget,
        index: u32,
    ) -> Result<Option<StringId>, Fault<H::Error>> {
        let mut buffer = [0u16; 20];
        let text = index_units(offset(index)?, &mut buffer).ok_or(Fault::Overflow)?;
        self.find(host, budget, text)
    }

    /// Read a field from the constructor's ordered list.
    pub fn class_field(
        &self,
        host: &H,
        budget: &mut Budget,
        class: ObjectId,
        ordinal: u32,
    ) -> Result<ClassField, Fault<H::Error>> {
        let link = self.find_field(class, Some(ordinal), || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        budget.check(host)?;
        Ok(link.ok_or(Fault::InvalidState)?.field)
    }

    fn field_link(&self, index: u32) -> Result<FieldLink, Fault<H::Error>> {
        let Entry::ClassField(link) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        if link.previous.is_some_and(|p| p >= index) {
            return Err(Fault::InvalidState);
        }
        Ok(link)
    }

    fn find_field<E>(
        &self,
        class: ObjectId,
        ordinal: Option<u32>,
        mut charge: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<FieldLink>, E>
    where
        E: From<Fault<H::Error>>,
    {
        let mut next = self.cursor.last_field;
        while let Some(index) = next {
            charge()?;
            // A field follows its owning class in storage.
            if index <= class.index() {
                break;
            }
            let link = self.field_link(index)?;
            if link.field.class == class && ordinal.is_none_or(|n| n == link.ordinal) {
                return Ok(Some(link));
            }
            next = link.previous;
        }
        Ok(None)
    }

    fn member_functions(
        &self,
        class: ObjectId,
        member: ObjectId,
        purpose: ClassMember,
    ) -> Result<FieldFunctions, Fault<H::Error>> {
        let ObjectKind::Function {
            program,
            environment,
            function,
            home,
        } = self.kind(class)?
        else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Function {
            program: other,
            environment: scope,
            function: initializer,
            home: owner,
        } = self.kind(member)?
        else {
            return Err(Fault::InvalidState);
        };
        let expected = match purpose {
            ClassMember::Field => home,
            ClassMember::InstanceMethod => Some(home.ok_or(Fault::InvalidState)?),
            ClassMember::StaticMethod => {
                home.ok_or(Fault::InvalidState)?;
                Some(class)
            }
        };
        if expected != owner
            || class.index() >= member.index()
            || program != other
            || environment != scope
            || function == initializer
        {
            return Err(Fault::InvalidState);
        }
        Ok(FieldFunctions {
            program,
            class: function,
            initializer,
        })
    }

    fn prepare_field(&self, field: ClassField) -> Result<FieldLink, Fault<H::Error>> {
        self.member_functions(field.class, field.initializer, ClassMember::Field)?;
        let previous = self.cursor.last_field;
        // Every successful attachment publishes a fresh initializer after
        // its constructor. This also prevents reuse across different lists.
        if previous.is_some_and(|p| p >= field.initializer.index()) {
            return Err(Fault::InvalidState);
        }
        match field.key {
            PropertyKey::String(id) => {
                self.string(id)?;
            }
            PropertyKey::Symbol(id) => {
                self.symbol(id)?;
            }
        }
        Ok(FieldLink {
            slot: self.capture_slot()?,
            field,
            ordinal: 0,
            previous,
            children: [None; 2],
            following: 0,
        })
    }

    /// A computed key may finish arbitrarily many other classes before
    /// returning. Count fields by constructor in the unpublished first
    /// field of each class rather than searching the global list again.
    fn restored_ordinal<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        root: &mut Option<u32>,
        class: ObjectId,
        slot: u32,
    ) -> Result<u32, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let Some(mut next) = *root else {
            *root = Some(slot);
            return Ok(0);
        };
        let mut bits = class.index();
        for _ in 0..=u32::BITS {
            input.check()?;
            let Entry::ClassField(node) = self.slot_mut(offset(next)?)? else {
                return Err(SnapshotError::Invalid);
            };
            if node.field.class == class {
                node.following = node.following.checked_add(1).ok_or(Fault::Overflow)?;
                return Ok(node.following);
            }
            let edge = node
                .children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            let Some(child) = *edge else {
                *edge = Some(slot);
                return Ok(0);
            };
            next = child;
            bits >>= 1;
        }
        Err(SnapshotError::Invalid)
    }

    /// Resolve the staged field lists against the restored program table.
    /// A class definition that threw may have only a prefix of its fields.
    pub fn check_fields<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        accepts: impl Fn(FieldFunctions, u32) -> Result<bool, Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut next = self.cursor.last_field;
        while let Some(index) = next {
            input.check()?;
            let link = self.field_link(index)?;
            SnapshotError::require_link(accepts(
                self.member_functions(
                    link.field.class,
                    link.field.initializer,
                    ClassMember::Field,
                )?,
                link.ordinal,
            ))?;
            next = link.previous;
        }
        Ok(())
    }

    /// An empty ordinary object cannot intercept an assignment to any
    /// key. Stop at exotic objects, including those with virtual keys.
    pub fn empty_parent(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let object = self.object(id)?;
        if matches!(object.kind, ObjectKind::Ordinary) && object.last().is_none() {
            Ok(object.prototype.parent())
        } else {
            Ok(None)
        }
    }

    /// Construct both arrays in site order. No caller can nominate an
    /// unrelated frozen object or publish a partly filled pair.
    pub async fn create_template<'a>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        site: TemplateSite,
        length: NonZeroU32,
        mut part: impl FnMut(u32) -> Result<TemplateStrings<'a>, Fault<H::Error>>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let prototype = Some(self.intrinsic(Intrinsic::ArrayPrototype)?);
        let kind = ObjectKind::Array {
            length: length.get(),
            writable: false,
        };
        let mut batch = self.batch();
        let cooked = batch.create_object(host, budget, kind, prototype)?;
        let raw = batch.create_object(host, budget, kind, prototype)?;
        for index in 0..length.get() {
            budget.enter(host).await?;
            let key = PropertyKey::String(batch.intern_index(host, budget, index)?);
            let pair = part(index)?;
            for (object, text) in [(cooked, pair.cooked), (raw, Some(pair.raw))] {
                let value = if let Some(text) = text {
                    let units = text.units();
                    Value::String(
                        pin!(batch.generate_string_funded(host, budget, units.len(), Part(units)))
                            .await?,
                    )
                } else {
                    Value::Undefined
                };
                let descriptor = Partial {
                    enumerable: Some(true),
                    ..Partial::value(value)
                };
                if !batch.define(host, budget, object, key, descriptor)? {
                    return Err(Fault::InvalidState);
                }
            }
        }
        let key = PropertyKey::String(batch.intern_str(host, budget, "raw")?);
        if !batch.define(
            host,
            budget,
            cooked,
            key,
            Partial::value(Value::Object(raw)),
        )? {
            return Err(Fault::InvalidState);
        }
        // All own properties, including length, are non-writable and non-configurable.
        batch.prevent_extensions(host, budget, raw)?;
        batch.prevent_extensions(host, budget, cooked)?;
        pin!(batch.commit_template(host, budget, site, cooked)).await?;
        Ok(cooked)
    }

    /// A template site is private to this realm and its retained code.
    pub async fn template(
        &self,
        host: &H,
        budget: &mut Budget,
        site: TemplateSite,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.check(host)?;
        let realm = self.realm();
        let mut next = self.cursor.last_template;
        while let Some(index) = next {
            budget.charge_fuel(host, 1).await?;
            let Entry::Template {
                site: current,
                value,
                previous,
                ..
            } = self.slot(index)?
            else {
                return Err(Fault::InvalidState);
            };
            if value.index() >= index || previous.is_some_and(|p| p >= index) {
                return Err(Fault::InvalidState);
            }
            if current == site && self.realm_of(value)? == realm {
                return Ok(Some(value));
            }
            next = previous;
        }
        Ok(None)
    }

    /// The registry is live authority, not part of the serialized heap.
    pub fn link_programs(
        &mut self,
        budget: &Budget,
        registration: &jillclimb_module_owner::Registration,
    ) -> Result<(), Fault<H::Error>> {
        self.require_published()?;
        budget.status()?;
        let account = registration.payer();
        account.check(budget)?;
        self.check_payer(budget)?;
        let registry = *registration.registry();
        if self.programs.is_none() {
            self.identify_cursors()?;
            self.funding.get_or_insert(Funding {
                account,
                active: None,
            });
            self.programs = Some(registry);
        }
        self.check_programs(registry)
    }

    /// An unlinked heap can still admit the first image of an empty table.
    pub const fn has_programs(&self) -> bool {
        self.programs.is_some()
    }

    pub fn check_programs<E>(
        &self,
        registry: jillclimb_module_owner::Registry,
    ) -> Result<(), Fault<E>> {
        if self.programs != Some(registry) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Dynamic requests need the issuing heap even before the first module is linked.
    pub fn program_heap(
        &self,
        budget: &Budget,
        registry: jillclimb_module_owner::Registry,
    ) -> Result<ModuleHeap, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.check_programs(registry)?;
        Ok(ModuleHeap::new(
            self.storage_owner.ok_or(Fault::InvalidState)?.0,
        ))
    }

    pub fn module_heap(&mut self, budget: &Budget) -> Result<ModuleHeap, Fault<H::Error>> {
        self.require_published()?;
        self.check_payer(budget)?;
        Ok(ModuleHeap::new(self.identify_storage()?.0))
    }

    /// Collection changes the physical coordinates even though it keeps
    /// the module heap registered. Lend its cursor until resolution.
    pub fn current_results(
        &self,
        budget: &Budget,
    ) -> Result<jillclimb_module_owner::CurrentResults<'_>, Fault<H::Error>> {
        self.require_published()?;
        self.check_payer(budget)?;
        budget.status()?;
        let owner = self.cursor_owner.as_ref().ok_or(Fault::InvalidState)?;
        Ok(jillclimb_module_owner::CurrentResults::new(&owner.0))
    }

    /// A scope index can outlive this borrow even before its first allocation.
    pub fn scope_owner(&mut self, budget: &Budget) -> Result<ScopeOwner, Fault<H::Error>> {
        self.require_published()?;
        budget.status()?;
        // Empty key frames and unpublished slack can lose their payer on
        // release or collection. They cannot grant a durable scope link.
        if self.programs.is_none() && self.cursor.slots == 0 {
            return Err(Fault::InvalidState);
        }
        let payer = self.funded(budget)?.account;
        Ok(ScopeOwner::new(
            self.identify_storage()?.0,
            self.identify_cursors()?.0,
            payer,
        ))
    }

    pub fn check_module_heap(&self, owner: ModuleHeap) -> Result<(), Fault<H::Error>> {
        if self.storage_owner.map(|id| ModuleHeap::new(id.0)) != Some(owner) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// The program table caches this identity independently of heap rollback.
    /// Hold the published heap through reservation and object creation.
    pub async fn create_import_meta(
        &mut self,
        host: &H,
        budget: &mut Budget,
        registration: &jillclimb_module_owner::Registration,
    ) -> Result<(ModuleHeap, ObjectId), Fault<H::Error>> {
        registration.payer().check(budget)?;
        let registry = *registration.registry();
        if self.programs.is_some_and(|current| current != registry) {
            return Err(Fault::InvalidState);
        }
        let owner = self.module_heap(budget)?;
        pin!(self.reserve(host, budget, 1, 0)).await?;
        let id = self.insert(host, budget, NewObject::ImportMeta, None)?;
        self.programs = Some(registry);
        Ok((owner, id))
    }

    /// Guest writes can change the prototype, properties and extensibility
    /// of import.meta. Its ordinary kind and creation after bootstrap persist.
    pub fn link_import_meta<R>(
        &mut self,
        budget: &Budget,
        input: &mut Decoder<'_, H, R>,
        registration: &jillclimb_module_owner::Registration,
        modules: impl Iterator<Item = Option<ObjectId>>,
    ) -> Result<ModuleHeap, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        self.require_published()?;
        self.check_payer(budget)?;
        budget.status()?;
        registration.payer().check(budget)?;
        let registry = *registration.registry();
        if self.programs.is_some_and(|current| current != registry) {
            return Err(SnapshotError::Invalid);
        }
        let mut last = 0;
        for &name in Intrinsic::ALL {
            input.check()?;
            last = last.max(self.intrinsic(name)?.index());
        }
        for meta in modules {
            input.check()?;
            let Some(id) = meta else { continue };
            if id.index() <= last {
                return Err(SnapshotError::Invalid);
            }
            let object = self.object_mut(id).map_err(SnapshotError::link)?;
            if object.realm != RealmId::PRIMARY
                || !matches!(object.kind, ObjectKind::Ordinary)
                || !matches!(object.state, ObjectState::Checked(None))
                || matches!(object.prototype.flags().role, ObjectRole::Original(_))
            {
                return Err(SnapshotError::Invalid);
            }
            object.prototype.flags_mut().role = ObjectRole::ImportMeta;
        }
        let owner = ModuleHeap::new(self.identify_storage()?.0);
        self.programs = Some(registry);
        Ok(owner)
    }

    pub fn create_object(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        if let ObjectKind::String(id) = kind {
            return self.create_wrapper(host, budget, WrapperData::String(id), prototype);
        }
        if let ObjectKind::Proxy { kind, slots } = kind {
            if prototype.is_some() {
                return Err(Fault::InvalidState);
            }
            return self.create_proxy(host, budget, kind, slots.ok_or(Fault::InvalidState)?);
        }
        self.check_new_kind(kind)?;
        self.insert_object(host, budget, kind, prototype)
    }

    // Finish checks that need temporary views of the heap before reserving
    // stack space for the insertion, even deep in a module job.
    fn check_new_kind(&self, kind: ObjectKind) -> Result<(), Fault<H::Error>> {
        // A native method must be restorable before it can be published.
        if let ObjectKind::HostMethod {
            binding, context, ..
        } = kind
            && !self
                .host_method_links(encode(self.cursor.slots)?, binding, context)
                .map_err(Fault::widen)?
        {
            return Err(Fault::InvalidState);
        }
        // A function's home must be bound in the batch that stages it.
        if matches!(kind, ObjectKind::Function { home: Some(_), .. }) {
            return Err(Fault::InvalidState);
        }
        // A copied brand carries no authority to publish another owner.
        if matches!(kind, ObjectKind::ArrayBuffer(_)) {
            return Err(Fault::InvalidState);
        }
        // A constructor can suspend for a prototype getter. A copied target
        // or cleanup ID is no proof of eligibility in the receiving heap.
        if let ObjectKind::WeakRef(target) = kind
            && self.weak_target(target.value())?.is_none()
        {
            return Err(Fault::InvalidState);
        }
        if let ObjectKind::FinalizationRegistry { cleanup } = kind
            && !self.kind(cleanup)?.is_callable()
        {
            return Err(Fault::InvalidState);
        }
        // Historical moves are admitted only while restoring. Live moves
        // must publish ownership in the same batch as the new alias.
        if let ObjectKind::DisposableStack(stack) = kind {
            let Stack::Original(list) = stack else {
                return Err(Fault::InvalidState);
            };
            if list != List::new(list.mode()) {
                return Err(Fault::InvalidState);
            }
        }
        // Captures and reciprocal cache links are published by their
        // owning constructors. Namespace shells require their tag and
        // fixed prototype. Collections also need a permanent table link.
        if has_immutable_capture(&kind)
            || matches!(
                kind,
                ObjectKind::ModuleNamespace { .. }
                    | ObjectKind::Collection(_)
                    | ObjectKind::SegmentIterator { .. }
                    | ObjectKind::Arguments { mapped: false }
            )
        {
            return Err(Fault::InvalidState);
        }
        // Revokers are capabilities issued only to a fresh pair. Cleared
        // pairs enter through revocation or checked restore.
        if matches!(kind, ObjectKind::ProxyRevoker(_)) {
            return Err(Fault::InvalidState);
        }
        // A locale index belongs to this heap. Even a copied, unbound
        // formatter can name a different string here or after rollback.
        if let ObjectKind::DateTimeFormat {
            locale, options, ..
        } = kind
            && !jillclimb_date_record::valid_locale(self.string(locale)?, options)
        {
            return Err(Fault::InvalidState);
        }
        if let ObjectKind::NumberFormat {
            locale, options, ..
        } = kind
            && !jillclimb_number_record::valid_locale(self.string(locale)?, options)
        {
            return Err(Fault::InvalidState);
        }
        // Check the immutable profile and input before accepting a live link.
        if let ObjectKind::Segmenter {
            locale,
            granularity,
        } = kind
        {
            Segmenter::from_slots(self.string(locale)?, self.string(granularity)?)
                .ok_or(Fault::InvalidState)?;
        }
        if let ObjectKind::Segments { segmenter, input } = kind {
            if !matches!(self.kind(segmenter)?, ObjectKind::Segmenter { .. }) {
                return Err(Fault::InvalidState);
            }
            self.string(input)?;
        }
        Ok(())
    }

    /// Box a primitive in a fresh slot. Heap indices are untrusted even
    /// after conversion has suspended to reserve space. Big integers belong
    /// to the caller's integer arena and require separate validation.
    pub fn create_wrapper(
        &mut self,
        host: &H,
        budget: &mut Budget,
        primitive: WrapperData,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let kind = match primitive {
            WrapperData::Boolean(value) => ObjectKind::Boolean(value),
            WrapperData::Number(value) => ObjectKind::Number(value),
            WrapperData::BigInt(id) => ObjectKind::BigInt(id),
            WrapperData::String(id) => {
                self.string(id)?;
                ObjectKind::String(id)
            }
            WrapperData::Symbol(id) => {
                self.symbol(id)?;
                ObjectKind::Symbol(id)
            }
        };
        self.insert_object(host, budget, kind, prototype)
    }

    /// Stage a fresh arguments object. Its indices precede its attributes
    /// in property order. No brand or identity escapes before both are ready.
    pub fn arguments<'heap, 'task>(
        &'heap mut self,
        host: &'task H,
        budget: &'task mut Budget,
    ) -> Result<ArgumentsBuilder<'heap, 'task, H>, Fault<H::Error>> {
        self.check_payer(budget)?;
        let mut batch = self.batch();
        let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
        let object = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
        Ok(ArgumentsBuilder {
            batch,
            host,
            budget,
            object,
            count: 0,
        })
    }

    /// Only checked restore accepts a historical UTF-16 position.
    pub fn create_string_iterator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        string: StringId,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.string(string)?;
        let kind = ObjectKind::StringIterator { string, index: 0 };
        self.insert_object(host, budget, kind, prototype)
    }

    /// Read one code point before reserving space for the result.
    /// An unpublished cursor could be reused if the batch rolls back.
    pub fn string_step(
        &mut self,
        iterator: ObjectId,
    ) -> Result<Option<StringStep>, Fault<H::Error>> {
        let ObjectKind::StringIterator { string, index } = self.kind(iterator)? else {
            return Ok(None);
        };
        self.require_published()?;
        let suffix = point_suffix(self.string(string)?, index).ok_or(Fault::InvalidState)?;
        let point = CodePoint::at(suffix, 0);
        Ok(Some(StringStep {
            owner: self.identify_cursors()?,
            iterator,
            string,
            index,
            point,
        }))
    }

    /// Capture only published iterators, whose slots cannot be recycled.
    pub fn array_cursor(&mut self, iterator: ObjectId) -> Result<ArrayCursor, Fault<H::Error>> {
        self.require_published()?;
        let ObjectKind::ArrayIterator {
            array: Some(source),
            index,
            kind,
        } = self.kind(iterator)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(ArrayCursor {
            owner: self.identify_cursors()?,
            iterator,
            source,
            position: jillclimb_length::Length::new(index).ok_or(Fault::InvalidState)?,
            kind,
        })
    }

    /// Assign the resolver to the new object, never to an existing ordinary slot.
    pub fn create_promise(
        &mut self,
        host: &H,
        budget: &mut Budget,
        initial: FreshPromise,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.insert(host, budget, NewObject::Promise(initial), prototype)
    }

    /// The executor's owner is always the slot it is about to occupy.
    pub fn create_executor(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.insert(host, budget, NewObject::Executor, prototype)
    }

    /// A lazy helper starts before its first guest call. Only the callback
    /// must be callable here, since a captured next may fail on first use.
    pub fn create_lazy_helper(
        &mut self,
        host: &H,
        budget: &mut Budget,
        iterator: ObjectId,
        next: Option<ObjectId>,
        start: LazyStart,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let state = Helper::Suspended(LazyCursor {
            iterator,
            next,
            position: LazyPosition::Start(start),
        });
        self.check_lazy_capture(self.slot_count()?, state)?;
        self.insert_object(host, budget, ObjectKind::IteratorHelper(state), prototype)
    }

    fn check_lazy_capture(&self, index: u32, state: Helper) -> Result<(), Fault<H::Error>> {
        if state.valid(
            index,
            |id| Ok(self.kind(id)?.is_callable()),
            |_, _, _| Ok(false),
        )? {
            Ok(())
        } else {
            Err(Fault::InvalidState)
        }
    }

    pub fn begin_lazy_step(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        expected: LazyCursor,
        returning: bool,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let object = self.object_mut(id)?;
        if object.kind != ObjectKind::IteratorHelper(Helper::Suspended(expected)) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        object.kind = ObjectKind::IteratorHelper(if returning && !expected.position.yielded() {
            Helper::Completed
        } else {
            Helper::Executing(jillclimb_iterator_state::Active::new(expected))
        });
        Ok(())
    }

    pub fn finish_lazy_step(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let object = self.object_mut(id)?;
        if !matches!(
            object.kind,
            ObjectKind::IteratorHelper(Helper::Executing(_) | Helper::Completed)
        ) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        object.kind = ObjectKind::IteratorHelper(Helper::Completed);
        Ok(())
    }

    /// The source and any captured next method must predate the helper.
    /// A non-callable next fails only if the guest steps the iterator.
    pub fn create_buffered_helper(
        &mut self,
        host: &H,
        budget: &mut Budget,
        iterator: ObjectId,
        next: Option<ObjectId>,
        mode: BufferedMode,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.object(iterator)?;
        if let Some(id) = next {
            self.object(id)?;
        }
        let (width, kind) = match mode {
            BufferedMode::Chunks(width) => (width, BufferKind::Chunks { yielded: false }),
            BufferedMode::Windows { width, partial } => (width, BufferKind::Windows { partial }),
        };
        let buffer = Buffered {
            iterator,
            next,
            width,
            kind,
        };
        self.insert_object(
            host,
            budget,
            ObjectKind::IteratorHelper(Helper::Buffered(buffer)),
            prototype,
        )
    }

    /// Keep the captured source and retained history with the executing
    /// helper while guest code supplies values. An early return completes
    /// before closing the source and may reenter the completed helper.
    pub fn begin_buffered_step(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        expected: Buffered,
        returning: bool,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let object = self.object_mut(id)?;
        let ObjectKind::IteratorHelper(Helper::Buffered(buffer)) = object.kind else {
            return Err(Fault::InvalidState);
        };
        if buffer != expected {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        object.kind = ObjectKind::IteratorHelper(if returning && !buffer.yielded() {
            Helper::Completed
        } else {
            Helper::Reading(buffer)
        });
        Ok(())
    }

    pub fn finish_buffered_step(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let object = self.object_mut(id)?;
        if !matches!(
            object.kind,
            ObjectKind::IteratorHelper(Helper::Reading(_) | Helper::Completed)
        ) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        object.kind = ObjectKind::IteratorHelper(Helper::Completed);
        Ok(())
    }

    /// Both captures must already exist. A custom species may supply
    /// an ordinary matcher and a virtual single-unit subject is valid.
    pub fn create_regexp_iterator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        capture: RegExpIteration,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let RegExpIteration {
            regexp,
            input,
            global,
            unicode,
        } = capture;
        self.object(regexp)?;
        self.string(input)?;
        let kind = ObjectKind::RegExpStringIterator {
            regexp,
            input,
            global,
            unicode,
            done: false,
        };
        self.insert_object(host, budget, kind, prototype)
    }

    /// Live iterators always start at zero. Historical positions enter
    /// only through restore's profile-specific boundary checks.
    pub fn create_segment_iterator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        segments: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        if !matches!(self.kind(segments)?, ObjectKind::Segments { .. }) {
            return Err(Fault::InvalidState);
        }
        let kind = ObjectKind::SegmentIterator { segments, index: 0 };
        self.insert_object(host, budget, kind, prototype)
    }

    /// Find the segment containing a UTF-16 offset. Its observable
    /// boundaries cannot themselves authorize cursor movement.
    pub fn segment_at(
        &self,
        host: &H,
        budget: &mut Budget,
        segmenter: ObjectId,
        input: StringId,
        index: usize,
    ) -> Result<Segment, Fault<H::Error>> {
        let ObjectKind::Segmenter {
            locale,
            granularity,
        } = self.kind(segmenter)?
        else {
            return Err(Fault::InvalidState);
        };
        let text = self.string(input)?;
        // Rebuild the boundary context from the immutable input. Only the
        // UTF-16 cursor needs to survive suspension or a snapshot.
        let mut cursor = Segmenter::from_slots(self.string(locale)?, self.string(granularity)?)
            .ok_or(Fault::InvalidState)?
            .scan(text);
        loop {
            let segment = match cursor.next_segment(|| budget.spend(host, Resource::Fuel, 1)) {
                Ok(Some(segment)) => segment,
                Ok(None) => return Err(Fault::InvalidState),
                Err(stop) => return Err(stop.fault()),
            };
            if index < segment.end() {
                return Ok(segment);
            }
        }
    }

    /// Prepare an advance from the live cursor. A rollback could recycle
    /// an unpublished object's index, so no step may escape a batch.
    pub fn segment_step(
        &mut self,
        host: &H,
        budget: &mut Budget,
        iterator: ObjectId,
    ) -> Result<Option<SegmentStep>, Fault<H::Error>> {
        self.check_payer(budget)?;
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::SegmentIterator { segments, index } = self.kind(iterator)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Segments { segmenter, input } = self.kind(segments)? else {
            return Err(Fault::InvalidState);
        };
        if index == self.string(input)?.len() {
            return Ok(None);
        }
        let segment = self.segment_at(host, budget, segmenter, input, index)?;
        if segment.start() != index {
            return Err(Fault::InvalidState);
        }
        Ok(Some(SegmentStep {
            owner: self.identify_cursors()?,
            iterator,
            segments,
            input,
            segment,
        }))
    }

    /// Stage one fresh callable without exposing either cache link.
    pub fn format_binding<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        formatter: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<FormatBinding<'a, H>, Fault<H::Error>> {
        let original = self.kind(formatter)?;
        if !matches!(
            original,
            ObjectKind::DateTimeFormat { bound: None, .. }
                | ObjectKind::NumberFormat { bound: None, .. }
                | ObjectKind::Collator { bound: None, .. }
        ) {
            return Err(Fault::InvalidState);
        }
        let mut batch = self.batch();
        let function = batch.create_object(host, budget, ObjectKind::Ordinary, prototype)?;
        Ok(FormatBinding {
            batch,
            host,
            budget,
            formatter,
            original,
            function,
        })
    }

    /// Both the receiver and any saved next method must already exist in
    /// this heap. Accept non-callable next objects until the first step.
    pub fn create_iterator_capture(
        &mut self,
        host: &H,
        budget: &mut Budget,
        iterator: ObjectId,
        capture: IteratorCapture,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.object(iterator)?;
        if let IteratorCapture::Wrapped(Some(id)) | IteratorCapture::AsyncFromSync(Some(id)) =
            capture
        {
            self.object(id)?;
        }
        let (kind, prototype) = match capture {
            IteratorCapture::Wrapped(next) => (
                ObjectKind::WrappedIterator { iterator, next },
                Intrinsic::WrapForValidIteratorPrototype,
            ),
            IteratorCapture::AsyncFromSync(next) => (
                ObjectKind::AsyncFromSync { iterator, next },
                Intrinsic::AsyncFromSyncIteratorPrototype,
            ),
            IteratorCapture::Reject => (
                ObjectKind::IteratorReject(iterator),
                Intrinsic::FunctionPrototype,
            ),
        };
        let prototype = self.intrinsic(prototype)?;
        self.insert_object(host, budget, kind, Some(prototype))
    }

    /// Install live authority on a fresh function only. Ordinary object
    /// creation from its brand always creates an unbound callable.
    pub fn create_host_function(
        &mut self,
        host: &H,
        budget: &mut Budget,
        brand: HostCallable,
        service: ExtensionId,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.funded(budget)?;
        let prototype = self.intrinsic(match brand {
            HostCallable::Function | HostCallable::Keyed(_) => Intrinsic::FunctionPrototype,
            HostCallable::HtmlDda => Intrinsic::ObjectPrototype,
        })?;
        let id = self.insert(
            host,
            budget,
            NewObject::Bound(brand, service),
            Some(prototype),
        )?;
        self.cursor.services = true;
        Ok(id)
    }

    /// The callee is a dynamic guest slot. Check its brand and the owner
    /// of the live grant together on the same host view.
    pub fn service(&self, id: ObjectId) -> Result<Option<ExtensionId>, Fault<H::Error>> {
        self.object(id)?.service(id)
    }

    /// Only the receiving host can give restored keys live authority.
    /// Keep the admitted rows borrowed through the final host check.
    /// Refusal or unwind leaves all previously unbound functions unbound.
    pub fn restore_functions(
        &mut self,
        completed: &mut jillclimb_snapshot::CompletedRestore<'_, H>,
        secondary_granted: fn(&H) -> bool,
        mut resolve: impl FnMut(HostFunctionKey) -> Result<Option<ExtensionId>, H::Error>,
    ) -> Result<(), Fault<H::Error>> {
        self.require_published()?;
        self.check_payer(completed.receiver().1)?;
        let secondary = self.has_secondary();
        let authorize = |completed: &mut jillclimb_snapshot::CompletedRestore<'_, H>| {
            if secondary {
                completed
                    .check_grant(Capability::SecondaryRealms, secondary_granted)
                    .map_err(Fault::widen)
            } else {
                Ok(())
            }
        };
        let slots = self
            .slots
            .write_polled(|| completed.check())?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let mut grants = RestoringGrants { slots, end: 0 };
        for (index, row) in grants.slots.iter_mut().enumerate() {
            completed.check()?;
            let Entry::Object(object) = &mut row.0 else {
                continue;
            };
            let Some(HostCallable::Keyed(key)) = object.kind.host_brand() else {
                continue;
            };
            object.check_function(self.cursor_owner)?;
            if object.id.index() != encode(index)?
                || !matches!(object.state, ObjectState::Checked(None))
            {
                return Err(Fault::InvalidState);
            }
            // The storage provider or a prior resolver may have revoked
            // the permission to restore children.
            authorize(completed)?;
            let grant = resolve(key);
            completed.check()?;
            let grant = grant.map_err(Fault::Host)?;
            // Reject withdrawal before a later callback can regrant it.
            authorize(completed)?;
            if let Some(service) = grant {
                grants.end = index.checked_add(1).ok_or(Fault::Overflow)?;
                object.state = ObjectState::Resolved(service);
            }
        }
        drop(resolve);
        completed.check()?;
        authorize(completed)?;
        self.cursor.services |= grants.commit();
        Ok(())
    }

    /// Rebinding changes only the live grant, never the guest brand.
    pub fn bind_service(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        service: Option<ExtensionId>,
    ) -> Result<(), Fault<H::Error>> {
        self.update_service(host, budget, id, ServiceUpdate::Set(service), || Ok(()))
    }

    /// A private restored service must not be granted twice, even if its
    /// public aliases were revoked in the meantime.
    pub fn claim_service<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        service: ExtensionId,
        reserve: impl FnOnce() -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        self.update_service(host, budget, id, ServiceUpdate::Claim(service), reserve)
    }

    /// A legacy script adapter has the same function brand as a native grant.
    /// Reconnect only when a native method refers to this exact function. Keep
    /// that method and the grant on one host loan until the peer accepts it.
    pub fn claim_native_service<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        service: ExtensionId,
        reserve: impl FnOnce() -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        self.require_published()?;
        self.funded(budget)?;
        budget.check(host)?;
        let index = offset(id.index())?;
        self.writable(index)?;
        let slots = self
            .slots
            .write_polled(|| budget.check(host))?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let object = slots
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .object_mut(id)?;
        object.check_function(self.cursor_owner)?;
        match (object.kind.host_brand(), object.state) {
            (Some(HostCallable::Function), ObjectState::Checked(None)) => {}
            (Some(HostCallable::Keyed(_)), ObjectState::Resolved(allowed))
                if allowed == service => {}
            (
                Some(HostCallable::Keyed(_)),
                ObjectState::Checked(None) | ObjectState::Resolved(_),
            ) => {
                return Err(Fault::MissingCapability(Capability::Extension));
            }
            _ => return Err(Fault::InvalidState),
        }
        for (pos, slot) in slots.iter().enumerate() {
            budget.check(host)?;
            let Entry::Object(method) = &slot.0 else {
                continue;
            };
            let ObjectKind::HostMethod {
                binding, context, ..
            } = method.kind
            else {
                continue;
            };
            if binding != id {
                continue;
            }
            let pos = encode(pos)?;
            if method.id.index() != pos || binding.index() >= pos || context.index() >= pos {
                return Err(Fault::InvalidState);
            }
            method.check_function(self.cursor_owner)?;
            let context = slots
                .get_mut(offset(context.index())?)
                .ok_or(Fault::Capacity)?
                .object_mut(context)?;
            if matches!(context.kind, ObjectKind::Await { .. }) {
                return Err(Fault::InvalidState);
            }
            context.check_function(self.cursor_owner)?;
            let grant = slots
                .get_mut(index)
                .ok_or(Fault::Capacity)?
                .object_mut(id)?;
            budget.charge(host, Resource::Fuel, 1)?;
            let result = reserve()?;
            grant.state = ObjectState::Granted(service);
            self.cursor.services = true;
            return Ok(result);
        }
        Err(Fault::InvalidState)
    }

    fn update_service<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        update: ServiceUpdate,
        reserve: impl FnOnce() -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        self.funded(budget)?;
        budget.check(host)?;
        let expected = self.object(id)?;
        expected.service(id)?;
        let next = match update {
            ServiceUpdate::Set(None) => ObjectState::Withdrawn,
            ServiceUpdate::Set(Some(service)) => ObjectState::Granted(service),
            ServiceUpdate::Claim(service) => {
                if !matches!(expected.state, ObjectState::Checked(None))
                    && expected.state != ObjectState::Resolved(service)
                {
                    return Err(Fault::InvalidState);
                }
                ObjectState::Granted(service)
            }
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object_mut(id)?;
        budget.check(host)?;
        if object.realm != expected.realm
            || object.kind != expected.kind
            || object.state != expected.state
        {
            return Err(Fault::InvalidState);
        }
        // Reserve the matching host root only after the final slot check.
        // A refused reservation must leave the grant available for retry.
        let result = reserve()?;
        object.state = next;
        self.cursor.services |= matches!(next, ObjectState::Granted(_));
        Ok(result)
    }

    /// Proxies forward prototype operations and have no ordinary parent.
    pub fn create_proxy(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: ProxyKind,
        slots: ProxySlots,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.insert_object(
            host,
            budget,
            ObjectKind::Proxy {
                kind,
                slots: Some(slots),
            },
            None,
        )
    }

    /// A fresh proxy and its adjacent revoker are published together. The
    /// caller cannot choose a different revoker target or supply cleared slots.
    pub fn create_revocable_proxy(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: ProxyKind,
        slots: ProxySlots,
        prototype: Option<ObjectId>,
    ) -> Result<(ObjectId, ObjectId), Fault<H::Error>> {
        let mut batch = self.batch();
        let proxy = batch.create_proxy(host, budget, kind, slots)?;
        let revoke = batch.insert_object(
            host,
            budget,
            ObjectKind::ProxyRevoker(Some(proxy)),
            prototype,
        )?;
        batch.commit();
        Ok((proxy, revoke))
    }

    fn insert_object(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.insert(host, budget, NewObject::Kind(kind), prototype)
    }

    fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        new: NewObject,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.check_payer(budget)?;
        if matches!(
            new,
            NewObject::Kind(ObjectKind::DisposableStack(Stack::Original(_)))
        ) {
            self.identify_cursors()?;
        }
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(id) = prototype {
            self.object(id)?;
        }
        let id = ObjectId::new(encode(self.cursor.slots)?);
        let mut prototype = Prototype::new(prototype, true);
        let (mut kind, state) = new.place(id, &mut prototype).map_err(Fault::widen)?;
        self.place_function(&mut kind)?;
        if let ObjectKind::Proxy {
            kind: declared,
            slots: Some(slots),
        } = kind
        {
            if !self
                .proxy_links(id.index(), Some(slots), kind.is_callable())
                .map_err(Fault::widen)?
            {
                return Err(Fault::InvalidState);
            }
            let base = self.constructor_target(slots.target)?;
            match self.proxy_target(base).map_err(Fault::widen)? {
                ProxyTarget::Known(actual) if actual == declared => {}
                ProxyTarget::Program { .. } => {}
                ProxyTarget::Known(_) | ProxyTarget::Bound(_) => return Err(Fault::InvalidState),
            }
        }
        self.check_promise_capture(&kind)?;
        if matches!(kind, ObjectKind::Generator(state) if state != GeneratorState::SuspendedStart)
            || matches!(kind, ObjectKind::AsyncGenerator(state) if state != AsyncGenerator::SuspendedStart)
        {
            return Err(Fault::InvalidState);
        }
        if let ObjectKind::Promise(promise) = kind
            && let Some(result) = promise.result()
        {
            use jillclimb_jobs::Settlement;
            let (Settlement::Rejected(value) | Settlement::Fulfilled(value)) = result;
            self.check_value(value)?;
        }
        let object = Object {
            realm: self.realm(),
            kind,
            prototype,
            state,
            id,
            last: None,
            private: None,
        };
        Ok(ObjectId::new(self.push(
            host,
            budget,
            Entry::Object(object),
        )?))
    }

    /// Matching table and object indices alone do not identify a realm.
    pub fn check_collections(&self, tables: &Collections<H>) -> Result<(), Fault<H::Error>>
    where
        H: CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        let heap = match self.cursor.collections {
            CollectionOwners::Empty => None,
            CollectionOwners::Restored => return Err(Fault::InvalidState),
            CollectionOwners::Live => Some(self.storage_owner.ok_or(Fault::InvalidState)?.0),
        };
        if !tables.matches_heap(heap) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// A retained entry cannot refer to an object still subject to rollback.
    /// Check symbol eligibility here, where the registry is available.
    pub fn collection_insertion<'a, B>(
        &'a self,
        tables: &'a mut KeyedTables<B, H::Error>,
        id: CollectionId,
        key: Value,
        value: Value,
    ) -> Result<jillclimb_collection::Insertion<'a, B, H::Error>, Fault<H::Error>>
    where
        B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
    {
        self.require_published()?;
        let owner = self.storage_owner.ok_or(Fault::InvalidState)?;
        if !tables.matches_heap(Some(owner.0))
            || self.kind(tables.owner(id)?)? != ObjectKind::Collection(id)
        {
            return Err(Fault::InvalidState);
        }
        let kind = tables.kind(id)?;
        if kind.is_weak() {
            self.weak_target(key)?.ok_or(Fault::InvalidState)?;
        } else {
            self.check_value(key)?;
        }
        if !kind.is_set() {
            self.check_value(value)?;
        }
        tables.insertion(jillclimb_collection::Owners::Heap(owner.0), id, key, value)
    }

    /// Derive both positions from this live iterator. Reservation of the
    /// guest result can suspend, so recheck this position when publishing.
    pub fn collection_step<'tables, B>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        tables: &'tables KeyedTables<B, H::Error>,
        iterator: ObjectId,
        kind: jillclimb_collection::Kind,
    ) -> Result<Option<CollectionStep<'tables>>, Fault<H::Error>>
    where
        B: AsRef<[CollectionSlot]> + AsMut<[CollectionSlot]>,
    {
        self.check_payer(budget)?;
        let ObjectKind::CollectionIterator(before) = self.kind(iterator)? else {
            return Ok(None);
        };
        self.require_published()?;
        let owner = self.cursor_owner.ok_or(Fault::InvalidState)?;
        if !tables.matches_heap(Some(self.storage_owner.ok_or(Fault::InvalidState)?.0)) {
            return Err(Fault::InvalidState);
        }
        if tables.kind(before.collection())? != kind {
            return Ok(None);
        }
        let mut after = before;
        let item = tables.next(cancel, budget, &mut after)?;
        Ok(Some(CollectionStep {
            tables: core::marker::PhantomData,
            owner,
            iterator,
            before,
            after,
            item,
        }))
    }

    /// Relink the decoded store against this heap before publishing authority.
    /// The realm's final heap scan checks the reverse links and iterator bounds.
    pub fn link_restored_collections<R>(
        &mut self,
        budget: &Budget,
        input: &mut Decoder<'_, H, R>,
        tables: jillclimb_collection::Unlinked<Collections<H>>,
        valid: impl Fn(&Self, Value) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Collections<H>, SnapshotError<H::Error, R::Error>>
    where
        H: CollectionAccess<CollectionError = <H as Host>::Error>,
        R: Reader,
    {
        self.require_published()?;
        // Independent restores can issue identical owner and table indices.
        // Admit both storage accounts before validating or publishing links.
        self.check_payer(budget)?;
        let mut tables = tables.link(
            budget,
            input,
            |owner, id| {
                Ok(matches!(self.kind(owner)?, ObjectKind::Collection(found) if found == id))
            },
            |value| valid(self, value),
            |id| Ok(self.symbol_key(id)?.is_none()),
        )?;
        match self.cursor.collections {
            CollectionOwners::Empty => self
                .check_collections(&tables)
                .map_err(SnapshotError::link)?,
            CollectionOwners::Restored => {
                tables
                    .link_heap(self.identify_storage()?.0)
                    .map_err(SnapshotError::link)?;
                self.cursor.collections = CollectionOwners::Live;
            }
            CollectionOwners::Live => return Err(SnapshotError::Invalid),
        }
        Ok(tables)
    }

    /// A wrapper number is local to its published buffer store.
    pub fn buffer_shape(
        &self,
        host: &H,
        buffers: &jillclimb_buffers::Buffers<H>,
        backing: jillclimb_buffers::BufferId,
    ) -> Result<jillclimb_typed_array::Buffer, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        let owner = self.storage_owner.ok_or(Fault::InvalidState)?;
        buffers.published_shape(host, owner.0, backing)
    }

    fn alias_backing(
        &self,
        buffer: ObjectId,
    ) -> Result<jillclimb_buffers::BufferId, Fault<H::Error>> {
        let ObjectKind::ArrayBuffer(backing) = self.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        Ok(backing)
    }

    /// Derive the immutable buffer link and extent together. Only restore
    /// can admit historical views on detached or shrunken buffers.
    pub async fn create_buffer_alias(
        &mut self,
        host: &H,
        budget: &mut Budget,
        buffers: &jillclimb_buffers::Buffers<H>,
        buffer: ObjectId,
        alias: BufferAlias,
        prototype: Option<ObjectId>,
    ) -> Result<Result<ObjectId, jillclimb_typed_array::Error>, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        let shape = self.buffer_shape(host, buffers, self.alias_backing(buffer)?)?;
        let kind = match alias {
            BufferAlias::Data {
                byte_offset,
                byte_length,
            } => {
                let view =
                    match jillclimb_typed_array::DataView::new(shape, byte_offset, byte_length) {
                        Ok(view) => view,
                        Err(error) => return Ok(Err(error)),
                    };
                ObjectKind::DataView { buffer, view }
            }
            BufferAlias::Elements {
                element,
                byte_offset,
                length,
            } => {
                let view = match jillclimb_typed_array::TypedArray::new(
                    element,
                    shape,
                    byte_offset,
                    length,
                ) {
                    Ok(view) => view,
                    Err(error) => return Ok(Err(error)),
                };
                ObjectKind::TypedArray { buffer, view }
            }
        };
        pin!(self.reserve(host, budget, 1, 0)).await?;
        self.insert_object(host, budget, kind, prototype).map(Ok)
    }

    /// Admit paired stores before lending buffer arguments to an extension.
    /// Empty stores need no identity. Restored wrappers require linking.
    pub fn check_buffers(
        &self,
        buffers: &jillclimb_buffers::Buffers<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        let heap = match self.cursor.buffers {
            BufferOwners::Unlinked(0) => None,
            BufferOwners::Unlinked(_) => return Err(Fault::InvalidState),
            BufferOwners::Live => Some(self.storage_owner.ok_or(Fault::InvalidState)?.0),
        };
        if !buffers.matches_heap(heap) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Check and link this exact pair before publishing authority.
    /// Return the timeout count from the same validated heap.
    pub fn link_restored_buffers<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        buffers: &mut jillclimb_buffers::Buffers<H>,
    ) -> Result<usize, SnapshotError<H::Error, R::Error>>
    where
        H: jillclimb_buffers::BufferHost,
        R: Reader,
    {
        if self.floor.is_some() {
            return Err(Fault::InvalidState.into());
        }
        let BufferOwners::Unlinked(count) = self.cursor.buffers else {
            return Err(Fault::InvalidState.into());
        };
        // Shapes and slot numbers can match across independently funded
        // restores. Check both sections against the original receiver
        // before assigning live ownership to either one.
        if self
            .funding
            .is_some_and(|funding| !input.is_receiver(funding.account))
        {
            return Err(SnapshotError::Invalid);
        }
        buffers.check_receiver(input)?;
        let timers = validate_buffer_links(input, self, buffers)?;
        if count != 0 || buffers.count() != 0 {
            buffers.link(self.identify_storage()?.0, count)?;
            self.cursor.buffers = BufferOwners::Live;
        }
        Ok(timers)
    }

    /// Stage the wrapper and optional view together. Resolve the destination
    /// before committing the backing store so nothing can fail after detach.
    pub async fn publish_buffer(
        &mut self,
        backing: jillclimb_buffers::Publication<'_, H>,
        prototype: Option<ObjectId>,
        view: Option<(jillclimb_binary::ElementType, ObjectId)>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        // An outer batch can discard the wrapper after the backing store
        // publishes its bytes and detaches the source. Neither effect rolls back.
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        // Restore requires dense owners in publication order. Check the
        // borrowed store before a transfer can detach its source.
        let first = match self.cursor.buffers {
            BufferOwners::Unlinked(0) => true,
            BufferOwners::Live => false,
            BufferOwners::Unlinked(_) => return Err(Fault::InvalidState),
        };
        let mut backing = backing.for_heap(self.identify_storage()?.0)?;
        if first != backing.first() {
            return Err(Fault::InvalidState);
        }
        let host = backing.host();
        let slots = if view.is_some() { 2 } else { 1 };
        pin!(self.reserve(host, backing.budget(), slots, 0)).await?;
        let mut batch = self.batch();
        let buffer =
            batch.create_object(host, backing.budget(), ObjectKind::Ordinary, prototype)?;
        let result = if let Some((element, parent)) = view {
            let view = jillclimb_typed_array::TypedArray::new(element, backing.shape(), 0, None)
                .map_err(|_| Fault::InvalidState)?;
            let kind = ObjectKind::TypedArray { buffer, view };
            batch.insert_object(host, backing.budget(), kind, Some(parent))?
        } else {
            buffer
        };
        let mut published = batch.heap.cursor;
        published.buffers = BufferOwners::Live;
        let destination = batch.heap.object_mut(buffer)?;
        backing.commit(|id| {
            destination.kind = ObjectKind::ArrayBuffer(id);
            // Batch restores this cursor even if a host destructor unwinds.
            batch.cursor = published;
        })?;
        Ok(result)
    }

    /// Publish the original constructor with both adjacent history slots.
    /// An enclosing batch must also own the root it would roll back.
    pub fn install_regexp(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let realm = self.realm();
        let root = root_index(realm, Intrinsic::RegExp)?;
        self.writable(root)?;
        let mut batch = self.batch();
        let kind = ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor));
        let ctor = batch.insert_object(host, budget, kind, prototype)?;
        budget.charge(host, Resource::Fuel, 2)?;
        let (head, tail) = jillclimb_regexp_record::History::empty().split();
        let slot = batch.capture_slot()?;
        batch.push(host, budget, Entry::RegExpHead(slot, head))?;
        let slot = batch.capture_slot()?;
        batch.push(host, budget, Entry::RegExpTail(slot, tail))?;

        // A host can exchange rows on the final writable borrow.
        let start = offset(ctor.index())?;
        let end = batch.heap.cursor.slots;
        let slots = batch.heap.slots.write();
        budget.check(host)?;
        let slots = slots?;
        let [
            HeapSlot(Entry::Object(object)),
            HeapSlot(Entry::RegExpHead(head_slot, _)),
            HeapSlot(Entry::RegExpTail(tail_slot, _)),
        ] = slots.get(start..end).ok_or(Fault::Capacity)?
        else {
            return Err(Fault::InvalidState);
        };
        object.check_history(realm, ctor, *head_slot, *tail_slot)?;
        publish_original(
            slots,
            batch.heap.cursor_owner,
            realm,
            Intrinsic::RegExp,
            ctor,
        )?;
        batch.commit();
        Ok(ctor)
    }

    pub fn regexp_history(&self) -> Result<jillclimb_regexp_record::History, Fault<H::Error>> {
        self.history_of(self.realm(), self.intrinsic(Intrinsic::RegExp)?)
    }

    fn history_of(
        &self,
        realm: RealmId,
        ctor: ObjectId,
    ) -> Result<jillclimb_regexp_record::History, Fault<H::Error>> {
        let start = offset(ctor.index())?;
        let Some(
            [
                HeapSlot(Entry::Object(object)),
                HeapSlot(Entry::RegExpHead(head_slot, head)),
                HeapSlot(Entry::RegExpTail(tail_slot, tail)),
                ..,
            ],
        ) = self.slots()?.get(start..)
        else {
            return Err(Fault::InvalidState);
        };
        object.check_history(realm, ctor, *head_slot, *tail_slot)?;
        Ok(jillclimb_regexp_record::History::join(*head, *tail))
    }

    /// Reserve two slots before publication. Keeping the seven time fields
    /// outside `ObjectKind` avoids enlarging every object and property.
    pub fn create_duration(
        &mut self,
        host: &H,
        budget: &mut Budget,
        duration: Duration,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let (head, tail) = duration.split();
        let mut batch = self.batch();
        let id = batch.insert_object(host, budget, ObjectKind::Duration(head), prototype)?;
        let slot = batch.capture_slot()?;
        batch.push(host, budget, Entry::DurationTail(slot, tail))?;
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }

    pub fn duration(&self, id: ObjectId) -> Result<Duration, Fault<H::Error>> {
        let ObjectKind::Duration(head) = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let next = id.index().checked_add(1).ok_or(Fault::InvalidState)?;
        let Entry::DurationTail(_, tail) = self.slot(next)? else {
            return Err(Fault::InvalidState);
        };
        Duration::join(head, tail).ok_or(Fault::InvalidState)
    }

    /// A private capture always follows its owner. Retain the published
    /// position so a later host view cannot silently exchange two tails.
    fn capture_slot(&self) -> Result<NonZeroU32, Fault<H::Error>> {
        NonZeroU32::new(self.slot_count()?).ok_or(Fault::InvalidState)
    }

    /// Reserve two slots plus one per argument before binding. The target
    /// always precedes the new object, so bound target chains are acyclic.
    pub fn create_bound_function(
        &mut self,
        host: &H,
        budget: &mut Budget,
        target: ObjectId,
        prototype: Option<ObjectId>,
        receiver: Value,
        args: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.check(host)?;
        if !self.kind(target)?.is_callable() {
            return Err(Fault::InvalidState);
        }
        let count = encode(args.len())?;
        // Check all references against the preexisting heap so a stale
        // handle cannot become valid by aliasing the new object.
        for value in core::iter::once(receiver).chain(args.iter().copied()) {
            budget.charge(host, Resource::Fuel, 1)?;
            self.check_value(value)?;
        }
        let base = self.constructor_target(target)?;
        let mut batch = self.batch();
        let id = batch.insert_object(
            host,
            budget,
            ObjectKind::BoundFunction { target, count },
            prototype,
        )?;
        let place = batch.parked_place()?;
        batch.push(
            host,
            budget,
            Entry::BoundReceiver {
                place,
                receiver,
                base,
            },
        )?;
        for &value in args {
            let place = batch.parked_place()?;
            batch.push(host, budget, Entry::BoundArgument(place, value))?;
        }
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }

    /// Index zero is the receiver. The remaining slots are private
    /// arguments in call order, never addressable as guest objects.
    pub fn bound_argument(&self, id: ObjectId, index: u32) -> Result<Value, Fault<H::Error>> {
        let ObjectKind::BoundFunction { count, .. } = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        if index > count {
            return Err(Fault::InvalidState);
        }
        let slot = id
            .index()
            .checked_add(1)
            .and_then(|start| start.checked_add(index))
            .ok_or(Fault::Overflow)?;
        match (index, self.slot(slot)?) {
            (0, Entry::BoundReceiver { receiver, .. }) => Ok(receiver),
            (1.., Entry::BoundArgument(_, value)) => Ok(value),
            _ => Err(Fault::InvalidState),
        }
    }

    /// Only bound functions inherit `[[Construct]]` directly. Stop at a
    /// proxy, whose own eligibility survives revocation. The private
    /// receiver slot holds the first non-bound target, so shared chains
    /// cost one lookup per snapshot link without changing live fuel.
    pub fn constructor_target(&self, id: ObjectId) -> Result<ObjectId, Fault<H::Error>> {
        if !matches!(self.kind(id)?, ObjectKind::BoundFunction { .. }) {
            return Ok(id);
        }
        let next = id.index().checked_add(1).ok_or(Fault::InvalidState)?;
        let Entry::BoundReceiver { base, .. } = self.slot(next)? else {
            return Err(Fault::InvalidState);
        };
        Ok(base)
    }

    /// Start an empty list or append one argument in pre-reserved storage.
    /// Publishing a new head leaves all earlier list prefixes intact.
    pub fn extend_list(
        &mut self,
        host: &H,
        budget: &mut Budget,
        item: Option<(ArgumentList, Value)>,
    ) -> Result<ArgumentList, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.require_published()?;
        self.append_argument(host, budget, item)
    }

    /// Iterator windows also build prefixes inside their batch. Keep
    /// provisional handles private until the batch commits its history.
    fn append_argument(
        &mut self,
        host: &H,
        budget: &mut Budget,
        item: Option<(ArgumentList, Value)>,
    ) -> Result<ArgumentList, Fault<H::Error>> {
        let item = if let Some((previous, value)) = item {
            Some((previous.resolve(self.cursor_owner)?, value))
        } else {
            None
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let entry = self.argument_entry(item)?;
        let owner = self.identify_cursors()?;
        let index = self.push(host, budget, entry)?;
        Ok(ArgumentList { owner, index })
    }

    fn parked_place(&mut self) -> Result<ParkedPlace, Fault<H::Error>> {
        let owner = self.identify_cursors()?;
        let index = self.slot_count()?;
        self.cursor.owns_tail = true;
        Ok(ParkedPlace { owner, index })
    }

    fn argument_entry(&mut self, item: Option<(u32, Value)>) -> Result<Entry, Fault<H::Error>> {
        let count = if let Some((previous, value)) = item {
            self.check_value(value)?;
            let Entry::Argument { count, .. } = self.slot(previous)? else {
                return Err(Fault::InvalidState);
            };
            count.checked_add(1).ok_or(Fault::Overflow)?
        } else {
            0
        };
        Ok(Entry::Argument {
            token: ParkedToken::new(self.parked_place()?),
            count,
            item,
        })
    }

    /// Only a private register can hold this token. Its slot cannot
    /// satisfy an ordinary guest object, string or symbol reference.
    pub fn argument_list(&self, token: Value) -> Result<ArgumentList, Fault<H::Error>> {
        let Value::Object(id) = token else {
            return Err(Fault::InvalidState);
        };
        self.argument_list_at(id.index())
    }

    /// Resolve a private list link stored by an iterator window.
    pub fn argument_list_at(&self, index: u32) -> Result<ArgumentList, Fault<H::Error>> {
        self.require_published()?;
        self.list_prefix(index)
    }

    fn list_prefix(&self, index: u32) -> Result<ArgumentList, Fault<H::Error>> {
        let owner = self.cursor_owner.ok_or(Fault::InvalidState)?;
        let list = ArgumentList { owner, index };
        self.argument_count(list)?;
        Ok(list)
    }

    pub fn argument_count(&self, list: ArgumentList) -> Result<usize, Fault<H::Error>> {
        let Entry::Argument { count, .. } = self.slot(list.resolve(self.cursor_owner)?)? else {
            return Err(Fault::InvalidState);
        };
        offset(count)
    }

    /// Fill an unpublished native frame in call order. Discard it on fault.
    pub fn copy_arguments(
        &self,
        host: &H,
        budget: &mut Budget,
        list: ArgumentList,
        dst: &mut [Value],
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        if dst.len() != self.argument_count(list)? {
            return Err(Fault::InvalidState);
        }
        self.walk_arguments(host, budget, list, Some(dst))?;
        Ok(())
    }

    /// Direct eval reads only the first value after evaluating all arguments.
    pub fn first_argument(
        &self,
        host: &H,
        budget: &mut Budget,
        list: ArgumentList,
    ) -> Result<Value, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.walk_arguments(host, budget, list, None)
    }

    fn walk_arguments(
        &self,
        host: &H,
        budget: &mut Budget,
        list: ArgumentList,
        mut dst: Option<&mut [Value]>,
    ) -> Result<Value, Fault<H::Error>> {
        let mut remaining = self.argument_count(list)?;
        let mut index = list.index;
        let mut first = Value::Undefined;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::Argument { count, item, .. } = self.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            if offset(count)? != remaining {
                return Err(Fault::InvalidState);
            }
            let Some((previous, value)) = item else {
                if remaining != 0 {
                    return Err(Fault::InvalidState);
                }
                budget.check(host)?;
                return Ok(first);
            };
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            if let Some(values) = &mut dst {
                *values.get_mut(remaining).ok_or(Fault::InvalidState)? = value;
            }
            first = value;
            index = previous;
        }
    }

    /// The caller reserves the owner and one private slot per input.
    /// All captures are resolved before publishing the helper.
    pub async fn create_joint_iterator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: JointKind,
        count: u32,
        item: impl Fn(u32) -> Result<JointItem, Fault<H::Error>>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        if matches!(kind, JointKind::Concat(Some(_))) {
            return Err(Fault::InvalidState);
        }
        let prototype = self.intrinsic(Intrinsic::IteratorHelperPrototype)?;
        let joint = JointIterator {
            state: GeneratorState::SuspendedStart,
            count,
            kind,
        };
        let mut batch = self.batch();
        let id = batch.insert_object(
            host,
            budget,
            ObjectKind::JointIterator(joint),
            Some(prototype),
        )?;
        for i in 0..count {
            budget.charge_fuel(host, 1).await?;
            let entry = batch.prepare_joint_item(id, item(i)?)?;
            batch.push(host, budget, entry)?;
        }
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }

    pub fn joint_item(&self, id: ObjectId, index: u32) -> Result<JointItem, Fault<H::Error>> {
        let slot = self.joint_slot(id, index)?;
        let Entry::JointItem(item, ..) = self.slot(slot)? else {
            return Err(Fault::InvalidState);
        };
        Ok(item)
    }

    /// A completed or abruptly stepped zip input must never be closed.
    pub fn finish_joint_item(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        index: u32,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let slot = self.joint_slot(id, index)?;
        let owner = offset(id.index())?;
        let at = offset(slot)?;
        self.writable(owner)?;
        self.writable(at)?;
        let [owner, capture] = self
            .slots
            .write()?
            .get_disjoint_mut([owner, at])
            .map_err(|_| Fault::Capacity)?;
        capture.check_index(slot, self.cursor_owner)?;
        let object = owner.object_mut(id)?;
        let ObjectKind::JointIterator(joint) = object.kind else {
            return Err(Fault::InvalidState);
        };
        let ObjectState::Zip(live) = &mut object.state else {
            return Err(Fault::InvalidState);
        };
        let Entry::JointItem(item, ..) = &mut capture.0 else {
            return Err(Fault::InvalidState);
        };
        if item.done || index >= joint.count || joint.state != GeneratorState::Executing {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        *live = live
            .and_then(|n| n.get().checked_sub(1))
            .and_then(NonZeroU32::new);
        item.done = true;
        Ok(())
    }

    fn joint_slot(&self, id: ObjectId, index: u32) -> Result<u32, Fault<H::Error>> {
        if !matches!(self.kind(id)?, ObjectKind::JointIterator(joint) if index < joint.count) {
            return Err(Fault::InvalidState);
        }
        id.index()
            .checked_add(1)
            .and_then(|start| start.checked_add(index))
            .ok_or(Fault::Overflow)
    }

    /// Called before appending each private slot, both at creation and
    /// on restore. Captures must predate the helper, including padding.
    fn prepare_joint_item(
        &mut self,
        id: ObjectId,
        item: JointItem,
    ) -> Result<Entry, Fault<H::Error>> {
        let ObjectKind::JointIterator(joint) = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let longest = matches!(
            joint.kind,
            JointKind::Zip(ZipMode::Longest) | JointKind::Keyed(ZipMode::Longest)
        );
        let concat = matches!(joint.kind, JointKind::Concat(_));
        if item.object.index() >= id.index()
            || item
                .method
                .is_some_and(|method| method.index() >= id.index())
            || matches!(item.padding, Value::Object(object) if object.index() >= id.index())
            || (!longest && !matches!(item.padding, Value::Undefined))
            || (item.done
                && (concat
                    || joint.state == GeneratorState::SuspendedStart
                    || (joint.state == GeneratorState::SuspendedYield && !longest)))
            || item.key.is_some() != matches!(joint.kind, JointKind::Keyed(_))
        {
            return Err(Fault::InvalidState);
        }
        self.object(item.object)?;
        self.check_value(item.padding)?;
        let callable = if let Some(method) = item.method {
            self.kind(method)?.is_callable()
        } else {
            false
        };
        // Zip can capture a non-callable next. It fails only if stepped.
        if !callable && (concat || joint.state == GeneratorState::SuspendedYield) {
            return Err(Fault::InvalidState);
        }
        let place = self.parked_place()?;
        if let Some(key) = item.key {
            self.check_value(key.value())?;
            // Captures are contiguous and private to this batch. The first
            // is the root of the same exact index used for proxy keys.
            let owner = offset(id.index())?;
            self.writable(owner)?;
            let start = owner.checked_add(1).ok_or(Fault::Overflow)?;
            let prior = self
                .slots
                .write()?
                .get_mut(start..self.cursor.slots)
                .ok_or(Fault::Capacity)?;
            if let Some(at) = NonZeroU32::new(encode(prior.len())?)
                && Keys::index_key(KeyIndex::Joint(start, place.owner, at), prior, key)?
            {
                return Err(Fault::InvalidState);
            }
        }
        if !callable || item.done {
            let (ObjectState::Zip(live) | ObjectState::UncheckedZip(live)) =
                &mut self.object_mut(id)?.state
            else {
                return Err(Fault::InvalidState);
            };
            *live = if callable {
                live.and_then(|n| n.get().checked_sub(1))
                    .and_then(NonZeroU32::new)
            } else {
                None
            };
        }
        Ok(Entry::JointItem(item, [None; 2], place))
    }

    fn object<E>(&self, id: ObjectId) -> Result<Object, Fault<E>> {
        let object = self.raw_object(id)?;
        // Await handlers belong to one internal Promise reaction. Even
        // typed guest edges such as a bound target cannot refer to them.
        if matches!(object.kind, ObjectKind::Await { .. }) {
            return Err(Fault::InvalidState);
        }
        Ok(object)
    }

    fn raw_object<E>(&self, id: ObjectId) -> Result<Object, Fault<E>> {
        let Entry::Object(object) = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(object)
    }

    fn object_mut(&mut self, id: ObjectId) -> Result<&mut Object, Fault<H::Error>> {
        Ok(self.object_and_queue(id)?.0)
    }

    fn object_and_queue(
        &mut self,
        id: ObjectId,
    ) -> Result<(&mut Object, &mut jillclimb_jobs::QueueOwner), Fault<H::Error>> {
        let index = offset(id.index())?;
        self.writable(index)?;
        let slot = self
            .slots
            .write()?
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .object_mut(id)?;
        Ok((slot, &mut self.jobs))
    }

    /// Only the receiver participates in a private name lookup.
    pub fn private(
        &self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
        name: PrivateId,
    ) -> Result<Option<PrivateElement>, Fault<H::Error>> {
        let result = self.private_link(host, budget, object, name)?;
        budget.check(host)?;
        Ok(result.own().map(|(_, element)| element))
    }

    fn private_link(
        &self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
        name: PrivateId,
    ) -> Result<PrivateLookup, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        Link::find(object, name, self.object(object)?.private, |index| {
            budget.charge(host, Resource::Fuel, 1)?;
            self.private_entry(index)
        })
    }

    fn private_entry(&self, index: u32) -> Result<Link, Fault<H::Error>> {
        let Entry::Private(link, _) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        Ok(*link)
    }

    /// Reserve one slot first. A duplicate brand returns false. Ordinary
    /// property extensibility and integrity have no effect on private names.
    pub fn add_private_field(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        name: PrivateId,
        value: Value,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.writable(offset(owner.index())?)?;
        let slot = self.private_link(host, budget, owner, name)?;
        budget.check(host)?;
        if !matches!(slot, PrivateLookup::Vacant) {
            return Ok(false);
        }
        self.check_value(value)?;
        self.link_private(
            host,
            budget,
            owner,
            name,
            Member::Own(PrivateElement::Field(value)),
        )?;
        Ok(true)
    }

    fn link_private(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        name: PrivateId,
        member: Member,
    ) -> Result<(), Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        let link = Link {
            owner,
            name,
            member,
            previous: self.object(owner)?.private,
        };
        self.link_entry(host, budget, Append::Private(link))
            .map_err(Fault::widen)
    }

    /// Install the constructor's private methods before running any fields.
    /// No guest code runs between the duplicate check and final publication.
    pub async fn add_instance_methods(
        &mut self,
        host: &H,
        budget: &mut Budget,
        class: ObjectId,
        receiver: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        self.writable(offset(receiver.index())?)?;
        let origin = self.object(class)?;
        if !matches!(origin.kind, ObjectKind::Function { .. }) {
            return Err(Fault::InvalidState);
        }
        let old = self.object(receiver)?.private;
        let mut next = origin.private;
        let mut count = 0usize;
        while let Some(index) = next {
            let link = self.class_member(host, budget, class, index)?;
            next = link.previous;
            if matches!(link.member, Member::Definition(_)) {
                if old.is_some() {
                    let slot = self.private_link(host, budget, receiver, link.name)?;
                    budget.check(host)?;
                    if !slot.can_stamp(index) {
                        return Ok(false);
                    }
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        budget.check(host)?;
        if count == 0 {
            return Ok(true);
        }

        pin!(self.reserve(host, budget, count, 0)).await?;
        let mut batch = self.batch();
        let mut previous = old;
        next = origin.private;
        while let Some(index) = next {
            let link = batch.class_member(host, budget, class, index)?;
            next = link.previous;
            if matches!(link.member, Member::Definition(_)) {
                let installed = Link {
                    owner: receiver,
                    member: Member::Instance(index),
                    previous,
                    ..link
                };
                let slot = batch.capture_slot()?;
                batch.push(
                    host,
                    budget,
                    Entry::Private(StoredLink::new(installed, slot), PrivateProof::default()),
                )?;
                previous = Some(slot);
            }
        }
        batch.heap.floor = batch.floor;
        let at = offset(class.index())?;
        batch.heap.writable(at)?;
        let slots = batch.heap.available_slots()?;
        // A derived constructor can stamp itself. Borrow the two
        // destinations together before the final cancellation check.
        let (source, target) = if class == receiver {
            (slots.get_mut(at).ok_or(Fault::Capacity)?, None)
        } else {
            let [source, target] = slots
                .get_disjoint_mut([at, offset(receiver.index())?])
                .map_err(|_| Fault::Capacity)?;
            (source, Some(target.object_mut(receiver)?))
        };
        let source = source.object_mut(class)?;
        if source.private != origin.private || source.kind != origin.kind {
            return Err(Fault::InvalidState);
        }
        let head = match target {
            Some(object) => &mut object.private,
            None => &mut source.private,
        };
        if *head != old {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        *head = previous;
        source.prototype.flags_mut().methods_shared = true;
        batch.commit();
        Ok(true)
    }

    fn class_member(
        &self,
        host: &H,
        budget: &mut Budget,
        class: ObjectId,
        index: NonZeroU32,
    ) -> Result<Link, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let link = self.private_entry(index.get())?;
        link.check(class, index)?;
        Ok(link)
    }

    /// A missing brand, method or getter-only accessor rejects assignment.
    /// The VM turns rejection into a `TypeError` even outside strict mode.
    pub fn set_private(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        name: PrivateId,
        value: Value,
    ) -> Result<PrivateSet, Fault<H::Error>> {
        self.check_payer(budget)?;
        let found = self.private_link(host, budget, owner, name)?;
        self.check_value(value)?;
        budget.check(host)?;
        match found.own() {
            None => Ok(PrivateSet::Reject),
            Some((_, PrivateElement::Functions(f))) => Ok(match f {
                PrivateFunctions::Single(
                    PrivateDeclaration::Method(_) | PrivateDeclaration::Get(_),
                ) => PrivateSet::Reject,
                PrivateFunctions::Single(PrivateDeclaration::Set(id)) => PrivateSet::Setter(id),
                PrivateFunctions::Pair(pair) => PrivateSet::Setter(pair.setter()),
            }),
            Some((index, PrivateElement::Field(_))) => {
                let Entry::Private(link, _) = self.slot_mut(offset(index.get())?)? else {
                    return Err(Fault::InvalidState);
                };
                budget.check(host)?;
                *link.field_mut(owner, name, index)? = value;
                Ok(PrivateSet::Written)
            }
        }
    }

    pub fn kind(&self, id: ObjectId) -> Result<ObjectKind, Fault<H::Error>> {
        self.kind_compact(id).map_err(Fault::widen)
    }

    /// Resolve a guest object without space for a host-service payload.
    pub fn kind_compact(&self, id: ObjectId) -> Result<ObjectKind, Fault<Infallible>> {
        Ok(self.object(id)?.kind.declaration())
    }

    /// Resolve one target for proxy creation, constructor checks and restore.
    pub fn proxy_target(&self, id: ObjectId) -> Result<ProxyTarget, Fault<Infallible>> {
        Ok(ProxyTarget::of(&self.object(id)?.kind))
    }

    /// Internal await identities never pass the ordinary object checks.
    /// Their creating realm can differ from that of the source promise.
    pub fn await_realm(&self, handler: ObjectId) -> Result<RealmId, Fault<H::Error>> {
        let object = self.raw_object(handler)?;
        if !matches!(object.kind, ObjectKind::Await { .. }) {
            return Err(Fault::InvalidState);
        }
        Ok(object.realm)
    }

    /// Bind only the original intrinsic callbacks of a published Promise.
    pub fn await_output(
        &self,
        pair: jillclimb_jobs::Callbacks,
    ) -> Result<jillclimb_jobs::AwaitOutput, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        self.original_pair(pair)?;
        let owner = self.cursor_owner.ok_or(Fault::InvalidState)?;
        Ok(jillclimb_jobs::AwaitOutput::new(owner.0, pair))
    }

    pub fn await_callbacks(
        &self,
        output: jillclimb_jobs::AwaitOutput,
    ) -> Result<jillclimb_jobs::Callbacks, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let owner = self.cursor_owner.ok_or(Fault::InvalidState)?;
        output.enter(owner.0).ok_or(Fault::InvalidState)
    }

    /// Rebind a parked output to the restored heap. Slot numbers
    /// survive restore but cannot authorize an earlier heap's continuation.
    pub fn parked_callbacks(
        &self,
        owner: ObjectId,
    ) -> Result<jillclimb_jobs::AwaitOutput, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let pair = AwaitHandlers::read(self, owner, true)?;
        self.await_output(pair.output.ok_or(Fault::InvalidState)?)
    }

    /// Identify an original intrinsic capability issued in heap order.
    /// Later thenable adoption pairs cannot own a suspended operation.
    pub fn original_pair(
        &self,
        callbacks: jillclimb_jobs::Callbacks,
    ) -> Result<jillclimb_jobs::Resolver, Fault<H::Error>> {
        let (pair, realm) = self.original_resolver(callbacks.resolve)?;
        if callbacks.resolve.index() >= callbacks.reject.index()
            || self.kind(callbacks.reject)?
                != ObjectKind::PromiseFunction(jillclimb_jobs::Function::Reject(pair))
            || self.realm_of(callbacks.reject)? != realm
        {
            return Err(Fault::InvalidState);
        }
        Ok(pair)
    }

    fn original_resolver(
        &self,
        id: ObjectId,
    ) -> Result<(jillclimb_jobs::Resolver, RealmId), Fault<H::Error>> {
        let resolve = self.object(id)?;
        let ObjectKind::PromiseFunction(jillclimb_jobs::Function::Resolve(pair)) = resolve.kind
        else {
            return Err(Fault::InvalidState);
        };
        if pair.promise().index() >= id.index()
            || jillclimb_jobs::Promise::new(pair.promise()).1 != pair
            || self.realm_of(pair.promise())? != resolve.realm
        {
            return Err(Fault::InvalidState);
        }
        Ok((pair, resolve.realm))
    }

    /// Reserve only the capability read for this provisional arena.
    pub fn reserve_request_result(
        &mut self,
        request: jillclimb_jobs::RequestResult<'_>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let callbacks = request
            .into_callbacks(&self.jobs)
            .ok_or(Fault::InvalidState)?;
        self.reserve_result(callbacks)
    }

    /// Use the result itself to reject duplicate owners during restore.
    /// Distinct callback identities alone do not guarantee exclusivity.
    fn reserve_result(
        &mut self,
        callbacks: jillclimb_jobs::Callbacks,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let pair = self.original_pair(callbacks)?;
        let id = pair.promise();
        let ObjectKind::Promise(promise) = &mut self.object_mut(id)?.kind else {
            return Err(Fault::InvalidState);
        };
        if !promise.reserve_result(pair) {
            return Err(Fault::InvalidState);
        }
        Ok(id)
    }

    // Mint once for detached work. Slot numbers survive a snapshot,
    // but a clone or restore must reject the original heap's cursors.
    fn identify_storage(&mut self) -> Result<HeapIdentity, Fault<H::Error>> {
        match self.storage_owner {
            Some(owner) => Ok(owner),
            None => self.identify_cursors(),
        }
    }

    fn place_function(&mut self, kind: &mut ObjectKind) -> Result<(), Fault<H::Error>> {
        if matches!(
            kind,
            ObjectKind::HostFunction(..) | ObjectKind::HostMethod { .. }
        ) {
            kind.place_host(self.identify_cursors()?.0);
            self.cursor.owns_tail = true;
        }
        Ok(())
    }

    fn identify_cursors(&mut self) -> Result<HeapIdentity, Fault<H::Error>> {
        if let Some(owner) = self.cursor_owner {
            return Ok(owner);
        }
        let owner = HeapIdentity(H::KEY_FRAMES.0.issue().ok_or(Fault::Overflow)?);
        self.cursor_owner = Some(owner);
        self.storage_owner = Some(owner);
        Ok(owner)
    }

    /// A guest getter releases its heap borrow. Keep the saved slots
    /// with their heap, and never let a rollback recycle them.
    pub fn suspend_getter<T>(&mut self, state: T) -> Result<PendingGetter<T>, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(PendingGetter {
            owner: self.identify_cursors()?,
            state,
        })
    }

    /// All transfers refer directly to the original list, including a
    /// transfer of a stack that was itself created by `move`.
    pub fn disposable_stack(&self, id: ObjectId) -> Result<Option<Disposable>, Fault<H::Error>> {
        // A batch may roll back and reuse slot indices. Never mint a
        // registration or cleanup cursor for an unpublished list.
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let object = self.object(id)?;
        let ObjectKind::DisposableStack(stack) = object.kind else {
            return Ok(None);
        };
        match stack {
            Stack::Original(list) => Ok(Some(Disposable {
                arena: self.cursor_owner.ok_or(Fault::InvalidState)?,
                root: id,
                list,
                head: object.cell_head()?.map(ResourceId),
            })),
            Stack::Moved(root) => self.disposable_list(root).map(Some),
        }
    }

    fn disposable_list(&self, root: ObjectId) -> Result<Disposable, Fault<H::Error>> {
        let object = self.object(root)?;
        let ObjectKind::DisposableStack(Stack::Original(list)) = object.kind else {
            return Err(Fault::InvalidState);
        };
        Ok(Disposable {
            arena: self.cursor_owner.ok_or(Fault::InvalidState)?,
            root,
            list,
            head: object.cell_head()?.map(ResourceId),
        })
    }

    /// Resolve the live owner and mark the synchronous stack disposed before
    /// handing out any cleanup cursor.
    pub fn dispose_stack(
        &mut self,
        host: &H,
        budget: &mut Budget,
        receiver: ObjectId,
    ) -> Result<Option<ResourceCursor<Method>>, Fault<H::Error>> {
        let owner = self.funded(budget)?.owned_stack(receiver)?;
        let stack = owner.stack;
        let Resources::Sync(root) = stack.resources() else {
            return Err(Fault::InvalidState);
        };
        self.edit_stack(host, budget, owner, StackEdit::Dispose)?;
        Ok(root.cursor(stack.head))
    }

    /// Recheck the complete ownership transition in one writable view.
    /// An abandoned batch may have used the same address for an empty list.
    fn edit_stack(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: OwnedStack,
        edit: StackEdit,
    ) -> Result<(), Fault<H::Error>> {
        if self.cursor_owner != Some(owner.stack.arena) {
            return Err(Fault::InvalidState);
        }
        self.writable(offset(owner.stack.root.index())?)?;
        let slots = self.slots.write()?;
        budget.check(host)?;
        owner.apply(slots, edit)
    }

    /// Every captured identity exists before insertion. Restore calls
    /// this same operation while only the preceding slots are visible.
    fn resource_link(
        &self,
        stack: Disposable,
        action: Action,
    ) -> Result<RegistrationLink, Fault<H::Error>> {
        let method = match action {
            Action::Call(Method::Use { method, receiver })
            | Action::Fallback { method, receiver } => {
                self.object(receiver)?;
                Some(method)
            }
            Action::Call(Method::Adopt {
                realm,
                method,
                value,
            }) => {
                self.global_scope(realm)?;
                self.check_value(value)?;
                Some(method)
            }
            Action::Call(Method::Defer(method)) => Some(method),
            Action::Empty => None,
        };
        if let Some(method) = method
            && !self.kind(method)?.is_callable()
        {
            return Err(Fault::InvalidState);
        }
        RegistrationLink::new(stack.root, self.slot_count()?, stack.head.map(|id| id.0))
    }

    /// A getter can move or dispose the list before registration resumes.
    /// Reload its owner and head, then publish the new link atomically.
    pub async fn add_resource(
        &mut self,
        host: &H,
        budget: &mut Budget,
        registration: Registration,
    ) -> Result<(), Fault<H::Error>> {
        self.funded(budget)?;
        let (root, mode, action) = match registration {
            Registration::Sync(root, capture) => {
                (root.owner, Mode::Sync, capture.bind(self.realm()))
            }
            Registration::Async(root, capture) => {
                (root.owner, Mode::Async, capture.bind(self.realm()))
            }
            Registration::Fallback {
                root,
                method,
                receiver,
            } => (
                root.owner,
                Mode::Async,
                Action::Fallback { method, receiver },
            ),
            Registration::Empty(root) => (root.owner, Mode::Async, Action::Empty),
        };
        let root = root.resolve(self.cursor_owner)?;
        let stack = self.disposable_list(root)?;
        if stack.mode() != mode {
            return Err(Fault::InvalidState);
        }
        let link = self.resource_link(stack, action)?;
        if stack.owner().is_none() {
            return budget.check(host);
        }
        pin!(self.reserve(host, budget, 1, 0)).await?;
        self.append_registration(
            host,
            budget,
            link,
            NewRegistration::Resource {
                list: stack.list,
                action,
            },
        )
    }

    /// Publish the new registration and its owner's head through one borrow.
    /// A host may replay a discarded owner even at the expected position.
    fn append_registration(
        &mut self,
        host: &H,
        budget: &mut Budget,
        link: RegistrationLink,
        new: NewRegistration,
    ) -> Result<(), Fault<H::Error>> {
        let owner = offset(link.owner().index())?;
        self.writable(owner)?;
        let index = self.cursor.slots;
        if offset(link.slot().get())? != index {
            return Err(Fault::InvalidState);
        }
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let arena = self.identify_cursors()?;
        let [root, slot] = self
            .available_slots()?
            .get_disjoint_mut([owner, index])
            .map_err(|_| Fault::Capacity)?;
        budget.check(host)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let object = root.object_mut(link.owner())?;
        let (kind, entry) = match new {
            NewRegistration::Resource { list, action } => (
                ObjectKind::DisposableStack(Stack::Original(list)),
                Entry::Resource {
                    link,
                    arena,
                    action,
                },
            ),
            NewRegistration::Finalizer {
                cleanup,
                holding,
                token,
            } => (
                ObjectKind::FinalizationRegistry { cleanup },
                Entry::FinalizationCell {
                    arena,
                    link,
                    cell: Cell::Registered { holding, token },
                },
            ),
        };
        if object.kind != kind || object.cell_head()? != link.previous() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        object.prepend_cell(link.slot().get())?;
        slot.0 = entry;
        self.cursor.slots = next;
        self.cursor.owns_tail = true;
        Ok(())
    }

    /// Revocable proxies and their revokers occupy adjacent slots. Borrow
    /// both from the same storage view before clearing either reference.
    pub fn revoke_proxy(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        self.funded(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let ObjectKind::ProxyRevoker(proxy) = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let Some(proxy) = proxy else {
            return budget.check(host);
        };
        if proxy.index().checked_add(1) != Some(id.index()) {
            return Err(Fault::InvalidState);
        }
        let a = offset(proxy.index())?;
        let b = offset(id.index())?;
        self.writable(a)?;
        self.writable(b)?;
        let [target, revoker] = self
            .available_slots()?
            .get_disjoint_mut([a, b])
            .map_err(|_| Fault::Capacity)?;
        let target = target.object_mut(proxy)?;
        let revoker = revoker.object_mut(id)?;
        let ObjectKind::Proxy { slots, .. } = &mut target.kind else {
            return Err(Fault::InvalidState);
        };
        if slots.is_none() || revoker.kind != ObjectKind::ProxyRevoker(Some(proxy)) {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        *slots = None;
        revoker.kind = ObjectKind::ProxyRevoker(None);
        Ok(())
    }

    /// Capture the initial value before argument coercion. A rolled-back
    /// object index could be reused, so only published Dates can escape.
    pub fn date_receiver(
        &mut self,
        id: ObjectId,
    ) -> Result<Option<(DateReceiver, DateValue)>, Fault<H::Error>> {
        let ObjectKind::Date(date) = self.kind(id)? else {
            return Ok(None);
        };
        self.require_published()?;
        let owner = self.identify_cursors()?;
        Ok(Some((DateReceiver { owner, id }, date)))
    }

    fn check_date_receiver(&self, receiver: DateReceiver) -> Result<(), Fault<H::Error>> {
        self.require_published()?;
        if self.cursor_owner != Some(receiver.owner) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Coercion can run another setter on this Date, so compare heap
    /// identity without requiring the original value to be unchanged.
    pub fn date_write<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        receiver: DateReceiver,
    ) -> Result<DateWrite<'a, H>, Fault<H::Error>> {
        self.check_date_receiver(receiver)?;
        self.check_payer(budget)?;
        let ObjectKind::Date(slot) = &mut self.object_mut(receiver.id)?.kind else {
            return Err(Fault::InvalidState);
        };
        Ok(DateWrite { host, budget, slot })
    }

    /// Only ECMAScript functions can carry a home object.
    pub fn home(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let ObjectKind::Function { home, .. } = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        Ok(home)
    }

    /// Validate retained cleanup handles and resolving rounds on this heap.
    /// The queued round is private until its exact delivery commits.
    fn check_promise_capture(&self, kind: &ObjectKind) -> Result<(), Fault<H::Error>> {
        use jillclimb_jobs::{Function, Settlement};
        let ObjectKind::PromiseFunction(function) = *kind else {
            return Ok(());
        };
        match function {
            Function::Resolve(pair) | Function::Reject(pair) => {
                let ObjectKind::Promise(promise) = self.kind(pair.promise())? else {
                    return Err(Fault::InvalidState);
                };
                if !pair.issued(promise) {
                    return Err(Fault::InvalidState);
                }
            }
            Function::Finally { ctor, callback, .. } => {
                let base = self.constructor_target(ctor)?;
                // Guest function eligibility comes from the program checked
                // by species selection and again when restoring the snapshot.
                match self.proxy_target(base).map_err(Fault::widen)? {
                    ProxyTarget::Known(ProxyKind::Constructor) | ProxyTarget::Program { .. } => {}
                    ProxyTarget::Known(_) | ProxyTarget::Bound(_) => {
                        return Err(Fault::InvalidState);
                    }
                }
                if !self.kind(callback)?.is_callable() {
                    return Err(Fault::InvalidState);
                }
            }
            Function::Thunk(Settlement::Fulfilled(value) | Settlement::Rejected(value)) => {
                self.check_value(value)?
            }
            Function::Element(_) | Function::RejectElement(_) => return Err(Fault::InvalidState),
            Function::Executor { .. } => {}
        }
        Ok(())
    }

    fn change(&self, kind: ObjectKind) -> Result<KindChange, Fault<H::Error>> {
        let proposed = if let ObjectKind::PromiseFunction(function) = kind {
            if matches!(function, jillclimb_jobs::Function::Executor { .. }) {
                return Err(Fault::InvalidState);
            }
            self.check_promise_capture(&kind)?;
            KindWrite::Handler(function)
        } else if let ObjectKind::Builtin(builtin) = kind {
            KindWrite::Builtin(builtin)
        } else {
            KindWrite::Shell(ShellKind::from_kind(kind).ok_or(Fault::InvalidState)?)
        };
        Ok(self.cursor.change(proposed))
    }

    /// Check cancellation and replace trusted internal slots. Registrations,
    /// buffer and collection owners, disposable lists and revocable pairs require
    /// dedicated operations.
    pub fn replace_kind(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        let change = self.change(kind)?;
        let object = self.object_mut(id)?;
        budget.check(host)?;
        object.change_kind(change)
    }

    pub fn promise_element(
        &self,
        id: ObjectId,
    ) -> Result<jillclimb_promise_elements::Element, Fault<H::Error>> {
        if let ObjectKind::PromiseFunction(jillclimb_jobs::Function::Element(item)) =
            self.kind(id)?
            && item.id() == id
        {
            return Ok(item);
        }
        Err(Fault::InvalidState)
    }

    pub fn close_elements(
        &self,
        head: PendingGetter<ObjectId>,
        kind: jillclimb_promise_elements::Kind,
        callback: ObjectId,
    ) -> Result<(ElementStep, jillclimb_promise_elements::ClosedGroup), Fault<H::Error>> {
        let item = self.promise_element(head.enter(self)?)?;
        let group = item.group().ok_or(Fault::InvalidState)?;
        let (next, closed) = item.open(kind, callback).map_err(Fault::widen)?.close();
        Ok((
            ElementStep {
                callback: head,
                group,
                next,
                closing: true,
            },
            closed,
        ))
    }

    pub fn capture_element(
        &self,
        callee: PendingGetter<ObjectId>,
        value: Value,
    ) -> Result<Option<ElementStep>, Fault<H::Error>> {
        use jillclimb_jobs::Function;
        use jillclimb_promise_elements::Kind;

        let id = callee.enter(self)?;
        let ObjectKind::PromiseFunction(function) = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let (mut item, secondary) = if let Function::Element(item) = function
            && item.id() == id
        {
            (item, false)
        } else if let Function::RejectElement(owner) = function {
            (self.promise_element(owner)?, true)
        } else {
            return Err(Fault::InvalidState);
        };
        if item.result().is_some() {
            return Ok(None);
        }
        let group = self
            .promise_element(item.first())?
            .group()
            .ok_or(Fault::InvalidState)?;
        if secondary && group.kind() != Kind::AllSettled {
            return Err(Fault::InvalidState);
        }
        let result = if secondary || group.kind() == Kind::Any {
            Err(value)
        } else {
            Ok(value)
        };
        item.capture(result);

        Ok(Some(ElementStep {
            callback: callee,
            group,
            next: item,
            closing: false,
        }))
    }

    /// Record the constructor's arguments once. Two undefined arguments
    /// leave the executor open. A copied observation cannot reopen it.
    pub fn capture_executor(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        resolve: Value,
        reject: Value,
    ) -> Result<bool, Fault<H::Error>> {
        use jillclimb_jobs::{Callbacks, Capture, Function};

        self.check_payer(budget)?;
        let ObjectKind::PromiseFunction(Function::Executor { id: owner, capture }) =
            self.kind(id)?
        else {
            return Err(Fault::InvalidState);
        };
        if id != owner {
            return Err(Fault::InvalidState);
        }
        if capture != Capture::Empty {
            return Ok(false);
        }
        let next = match (resolve, reject) {
            (Value::Undefined, Value::Undefined) => return Ok(true),
            (Value::Object(resolve), Value::Object(reject))
                if self.kind(resolve)?.is_callable() && self.kind(reject)?.is_callable() =>
            {
                Capture::Ready(Callbacks { resolve, reject })
            }
            _ => Capture::Invalid,
        };
        let ObjectKind::PromiseFunction(Function::Executor { id: owner, capture }) =
            &mut self.object_mut(id)?.kind
        else {
            return Err(Fault::InvalidState);
        };
        if *owner != id || *capture != Capture::Empty {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        *capture = next;
        Ok(true)
    }

    /// Derive the writable receiver from the resolver. No checked claim
    /// can escape across a later host cancellation.
    pub fn claim_promise(
        &mut self,
        host: &H,
        budget: &mut Budget,
        pair: jillclimb_jobs::Resolver,
    ) -> Result<(), Fault<H::Error>> {
        self.edit_promise(host, budget, pair.promise())?
            .edit
            .claim(pair)
    }

    /// Hold the funded dependency while the graph prepares its live stage.
    /// The last cancellation check covers both writable loans. No callback
    /// can stop the meter between that check and marking the result handled.
    pub fn observe_dependency<F>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        prepare: impl FnOnce(&mut Budget) -> Result<F, Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        F: FnOnce(),
    {
        self.require_published()?;
        self.check_payer(budget)?;
        let ObjectKind::Promise(promise) = &mut self.object_mut(id)?.kind else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        let mut handled = *promise;
        if handled.id() != id || !handled.observe() {
            return Err(Fault::InvalidState);
        }
        let complete = prepare(budget)?;
        budget.check(host)?;
        *promise = handled;
        complete();
        Ok(())
    }

    /// Keep the target and its referrer together while specifier and
    /// attribute conversion can call out to guest code.
    pub fn create_import_shell(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prototype: Option<ObjectId>,
        referrer: Option<u32>,
    ) -> Result<ImportShell, Fault<H::Error>> {
        self.require_published()?;
        let owner = self.identify_cursors()?;
        let mut batch = self.batch();
        let id = batch.insert(host, budget, NewObject::ImportShell, prototype)?;
        budget.check(host)?;
        batch.commit();
        Ok(ImportShell(PendingGetter {
            owner,
            state: (id, referrer),
        }))
    }

    /// Only a request prepared on this heap can publish a load. Check the
    /// live destination again after the job reservation may have parked.
    pub fn enqueue_import(
        &mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        prepared: PreparedImport,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.payer(budget)?;
        let request = prepared.enter(self)?;
        let id = request.promise;
        let realm = self.realm();
        let (object, queue) = self.object_and_queue(id)?;
        object.require_import_shell()?;
        if realm != RealmId::PRIMARY || object.realm != RealmId::PRIMARY {
            return Err(Fault::MissingCapability(
                jillclimb_policy::Capability::ModuleLoader,
            ));
        }
        budget.check(host)?;
        let promise = queue.import(&RequestOwner(()), jobs, host, budget, request)?;
        object.publish_import(promise);
        Ok(id)
    }

    /// Conversion failed before enqueueing the job. A slot number alone
    /// cannot authorize replacing an ordinary object with a rejected promise.
    pub fn reject_import(
        &mut self,
        host: &H,
        budget: &mut Budget,
        shell: ImportShell,
        reason: Value,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.check_payer(budget)?;
        let (id, _) = shell.0.enter(self)?;
        self.check_value(reason)?;
        let object = self.object_mut(id)?;
        object.require_import_shell()?;
        budget.check(host)?;
        object.publish_import(jillclimb_jobs::Promise::completed(id, Err(reason)));
        Ok(id)
    }

    /// Install and fund an isolated wait on an already published Promise.
    pub fn register_waiter(
        &mut self,
        host: &H,
        budget: &mut Budget,
        buffers: &jillclimb_buffers::Buffers<H>,
        waiter: jillclimb_jobs::Waiter,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        self.require_published()?;
        let jobs = budget.reserve(host, live::Jobs, usize::from(waiter.deadline.is_some()))?;
        let (id, _) = self.install_waiter(host, &jobs, false, buffers, waiter)?;
        jobs.keep();
        Ok(id)
    }

    fn install_waiter(
        &mut self,
        host: &H,
        jobs: &Reservation<'_, live::Jobs>,
        external: bool,
        buffers: &jillclimb_buffers::Buffers<H>,
        waiter: jillclimb_jobs::Waiter,
    ) -> Result<(ObjectId, jillclimb_buffers::BufferId), Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        self.check_payer(jobs)?;
        let (pair, _) = self.original_resolver(waiter.resolve)?;
        let id = pair.promise();
        let ObjectKind::ArrayBuffer(backing) = self.kind(waiter.buffer)? else {
            return Err(Fault::InvalidState);
        };
        let owner = self.storage_owner.ok_or(Fault::InvalidState)?;
        let (shape, shared) = buffers.wait_shape(host, owner.0, backing)?;
        if shared != external
            || jobs.amount() != usize::from(shared || waiter.deadline.is_some())
            || !shape.is_shared()
            || shape.byte_length().saturating_sub(waiter.byte_offset) < size_of::<i32>()
        {
            return Err(Fault::InvalidState);
        }
        let slot = self.fresh_promise(id)?;
        *slot = jillclimb_jobs::Promise::waiting(id, waiter).ok_or(Fault::InvalidState)?;
        Ok((id, backing))
    }

    /// Promise tokens may coincide across agents on the same queue.
    /// Use the first successful registration's enrollment for selection too.
    pub fn wait_participant<'a>(
        &self,
        budget: &Budget,
        agent: &'a jillclimb_shared_wait::Agent<'a>,
    ) -> Result<jillclimb_shared_wait::Participant<'a>, Fault<H::Error>> {
        self.check_payer(budget)?;
        agent.payer().check(budget)?;
        agent.for_heap(self.wait_agent).map_err(Fault::widen)
    }

    /// External registrations keep strictly increasing tokens even when a
    /// collection lets new promises reuse the slots of retired waiters.
    pub fn wait_token(&self, promise: ObjectId) -> Result<NonZeroU32, Fault<H::Error>> {
        let slot = NonZeroU32::new(promise.index()).ok_or(Fault::InvalidState)?;
        slot.checked_add(self.wait_origin).ok_or(Fault::Overflow)
    }

    pub fn wait_promise(
        &self,
        budget: &Budget,
        agent: &jillclimb_shared_wait::Agent<'_>,
        token: NonZeroU32,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.wait_participant(budget, agent)?;
        if token.get() > self.last_wait {
            return Err(Fault::InvalidState);
        }
        let slot = token
            .get()
            .checked_sub(self.wait_origin)
            .and_then(NonZeroU32::new)
            .ok_or(Fault::InvalidState)?;
        Ok(ObjectId::new(slot.get()))
    }

    /// Keep the checked writable slot and its job budget borrowed until
    /// the monitor accepts removal. An abandoned wake changes neither.
    pub fn prepare_wake<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        buffers: &'a jillclimb_buffers::Buffers<H>,
        id: ObjectId,
        waiter: jillclimb_jobs::Waiter,
    ) -> Result<WaitWake<'a, H>, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        self.check_payer(budget)?;
        self.require_published()?;
        let (pair, realm) = self.original_resolver(waiter.resolve)?;
        if pair.promise() != id {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::ArrayBuffer(backing) = self.kind(waiter.buffer)? else {
            return Err(Fault::InvalidState);
        };
        let owner = self.storage_owner.ok_or(Fault::InvalidState)?;
        let (shape, shared) = buffers.wait_shape(host, owner.0, backing)?;
        if !shape.is_shared()
            || shape.byte_length().saturating_sub(waiter.byte_offset) < size_of::<i32>()
        {
            return Err(Fault::InvalidState);
        }
        let backing = if shared {
            Some((
                backing,
                self.wait_agent.ok_or(Fault::InvalidState)?,
                self.wait_token(id)?,
            ))
        } else {
            None
        };
        let object = self.object_mut(id)?;
        let ObjectKind::Promise(slot) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        if object.realm != realm || slot.waiter() != Some(waiter) {
            return Err(Fault::InvalidState);
        }
        let woken = slot.woken(pair).ok_or(Fault::InvalidState)?;
        let timed = waiter.deadline.is_some();
        if (shared || timed) && !budget.has_committed_job() {
            return Err(Fault::InvalidState);
        }
        Ok(WaitWake {
            slot,
            woken,
            host,
            budget,
            buffers,
            backing,
            offset: waiter.byte_offset,
            resolve: waiter.resolve,
            timed,
        })
    }

    fn fresh_promise(
        &mut self,
        id: ObjectId,
    ) -> Result<&mut jillclimb_jobs::Promise, Fault<H::Error>> {
        let ObjectKind::Promise(promise) = &mut self.object_mut(id)?.kind else {
            return Err(Fault::InvalidState);
        };
        if *promise != jillclimb_jobs::Promise::new(id).0 {
            return Err(Fault::InvalidState);
        }
        Ok(promise)
    }

    /// Resolve the live receiver before a queue operation. A successful
    /// edit publishes in place, even if later work by the caller fails.
    fn edit_promise<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        id: ObjectId,
    ) -> Result<PromiseEdit<'a, H>, Fault<H::Error>> {
        self.require_published()?;
        self.payer(budget)?;
        let (object, queue) = self.object_and_queue(id)?;
        budget.check(host)?;
        let ObjectKind::Promise(destination) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        if destination.id() != id {
            return Err(Fault::InvalidState);
        }
        Ok(PromiseEdit {
            edit: destination.edit_with(&RequestOwner(()), queue),
            host,
            budget,
        })
    }

    /// Admit the captured edges before the queue consumes a resolver round.
    /// The pair selects the receiver. No writable edit escapes with authority
    /// to substitute a different receiver or an unchecked callback.
    pub fn adopt_promise(
        &mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        pair: jillclimb_jobs::Resolver,
        thenable: ObjectId,
        then: jillclimb_jobs::Callback,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.object::<H::Error>(thenable)?;
        if !self.object::<H::Error>(then.function)?.kind.is_callable() {
            return Err(Fault::InvalidState);
        }
        let destination = self.edit_promise(host, budget, pair.promise())?;
        destination.edit.adopt(
            jobs,
            destination.host,
            destination.budget,
            pair,
            thenable,
            then,
        )
    }

    /// Capture the heap layout before staging reactions. An empty list
    /// carries no queue links and still needs a live destination.
    pub fn prepare_settlement<'q>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &'q mut jillclimb_jobs::Jobs<H>,
        (promise, pair): (jillclimb_jobs::Promise, jillclimb_jobs::Resolver),
        result: jillclimb_jobs::Settlement,
        select: impl FnMut(jillclimb_jobs::RealmTarget) -> Result<RealmId, Fault<H::Error>>,
    ) -> Result<PreparedSettlement<'q, H>, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.check_jobs(jobs, budget)?;
        let owner = self.suspend_getter(())?;
        let plan = jobs.prepare_settlement(host, budget, promise, pair, result, select)?;
        Ok(PreparedSettlement { owner, plan })
    }

    /// Keep the selector on the captured layout while it suspends.
    pub async fn prepare_settlement_async<'q, 's, S>(
        &'s mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &'q mut jillclimb_jobs::Jobs<H>,
        (promise, pair): (jillclimb_jobs::Promise, jillclimb_jobs::Resolver),
        result: jillclimb_jobs::Settlement,
        select: impl FnOnce(&'s Self) -> S + Send,
    ) -> Result<PreparedSettlement<'q, H>, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
        S: jillclimb_jobs::RealmSelector<H> + Send,
    {
        self.check_jobs(jobs, budget)?;
        let owner = self.suspend_getter(())?;
        let plan = core::pin::pin!(jobs.prepare_settlement_async(
            host,
            budget,
            promise,
            pair,
            result,
            select(self)
        ))
        .await?;
        Ok(PreparedSettlement { owner, plan })
    }

    /// A settlement plan owns its reactions and selects its own receiver.
    pub fn settle_promise(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prepared: PreparedSettlement<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        // A caller can supply a missing object or a slot of the wrong kind.
        let PreparedSettlement { owner, plan } = prepared;
        owner.enter(self)?;
        self.check_value(plan.value())?;
        let destination = self.edit_promise(host, budget, plan.id())?;
        plan.commit_to(
            &RequestOwner(()),
            destination.host,
            destination.budget,
            destination.edit,
        )
    }

    /// An unused queue may already have charged storage even when its
    /// arena link is absent. Match both allocations before joining them.
    pub fn check_jobs(
        &self,
        jobs: &jillclimb_jobs::Jobs<H>,
        budget: &Budget,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost,
    {
        self.check_payer(budget)?;
        self.jobs.check_storage(jobs, budget)
    }

    /// Compare the queue and its writable head after any suspended preparation.
    /// Equal realm and slot numbers can occur in independently restored heaps.
    pub fn dispatch_job(
        &self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        prepared: jillclimb_jobs::Dispatch,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.require_published()?;
        if !self.jobs.bound() {
            return Err(Fault::InvalidState);
        }
        jobs.dispatch(&RequestOwner(()), &self.jobs, host, budget, prepared)
    }

    /// A zero-capacity restore has no arena. Keep its receiver borrowed
    /// within the lifetime of the exclusive restore payer.
    pub fn restore_jobs<'heap, 'staged>(
        &'heap mut self,
        jobs: &mut jillclimb_jobs::Restore<'staged, H>,
    ) -> Result<JobLinks<'heap, H>, Fault<H::Error>>
    where
        'staged: 'heap,
        H: jillclimb_jobs::JobHost,
    {
        self.require_published()?;
        let payer = self.funding.map(|funding| funding.account);
        jobs.bind(&mut self.jobs, payer)?;
        Ok(JobLinks(self, payer))
    }

    /// Check the phase again in the writable view after a possible fuel wait.
    pub fn step_generator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        step: GeneratorStep,
    ) -> Result<(), Fault<H::Error>> {
        let (expected, next) = match step {
            GeneratorStep::Start => (GeneratorState::SuspendedStart, GeneratorState::Executing),
            GeneratorStep::Resume => (GeneratorState::SuspendedYield, GeneratorState::Executing),
            GeneratorStep::Yield => (GeneratorState::Executing, GeneratorState::SuspendedYield),
            GeneratorStep::Finish => (GeneratorState::Executing, GeneratorState::Completed),
        };
        *self.generator_slot(host, budget, owner, expected)? = next;
        Ok(())
    }

    /// Lend the selected initial phase and its payer through frame retirement.
    pub fn prepare_generator_close<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        owner: ObjectId,
    ) -> Result<GeneratorClose<'a, H, GeneratorState>, Fault<H::Error>> {
        let state = self.generator_slot(host, budget, owner, GeneratorState::SuspendedStart)?;
        Ok(jillclimb_generator_close::prepare(
            host,
            budget,
            owner,
            state,
            GeneratorState::Completed,
        ))
    }

    fn generator_slot(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        expected: GeneratorState,
    ) -> Result<&mut GeneratorState, Fault<H::Error>> {
        self.require_published()?;
        self.payer(budget)?;
        let object = self.object_mut(owner)?;
        budget.check(host)?;
        let ObjectKind::Generator(state) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        if *state != expected {
            return Err(Fault::InvalidState);
        }
        Ok(state)
    }

    /// Check the writable slot against the phase and queue observed by the VM.
    /// It may have suspended for storage before obtaining this borrow.
    pub fn edit_async_generator<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        owner: ObjectId,
        expected: AsyncGenerator,
    ) -> Result<GeneratorEdit<'a, H>, Fault<H::Error>> {
        self.require_published()?;
        self.payer(budget)?;
        let (object, queue) = self.object_and_queue(owner)?;
        budget.check(host)?;
        let ObjectKind::AsyncGenerator(state) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        if *state != expected {
            return Err(Fault::InvalidState);
        }
        Ok(GeneratorEdit {
            queue,
            host,
            budget,
            owner,
            state,
        })
    }

    /// Link requests only to the empty generator shell for which they were decoded.
    pub fn restore_requests(
        &mut self,
        restored: jillclimb_jobs::RestoredRequests,
        expected: AsyncGenerator,
    ) -> Result<(), Fault<H::Error>> {
        let (object, owner) = self.object_and_queue(restored.owner())?;
        if !matches!(object.kind,ObjectKind::AsyncGenerator(state) if state==expected) {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::AsyncGenerator(
            AsyncGenerator::Executing(queue) | AsyncGenerator::Draining(queue),
        ) = &mut object.kind
        else {
            return Err(Fault::InvalidState);
        };
        if queue.count() != 0 {
            return Err(Fault::InvalidState);
        }
        let linked = restored
            .into_owned(RequestOwner(()), owner)
            .ok_or(Fault::InvalidState)?;
        *queue = PendingRequests(linked);
        Ok(())
    }

    /// Only the heap assigning the destination can issue a disposer. The
    /// key stays with the pending guest call, outside the stored promise.
    pub fn create_disposal(
        &mut self,
        host: &H,
        budget: &mut Budget,
        prototype: ObjectId,
    ) -> Result<DisposalKey, Fault<H::Error>> {
        self.require_published()?;
        self.check_payer(budget)?;
        let heap = self.identify_cursors()?;
        let mut batch = self.batch();
        let id = batch.insert(host, budget, NewObject::Disposal, Some(prototype))?;
        budget.check(host)?;
        batch.commit();
        Ok(DisposalKey { heap, id })
    }

    /// Reject a stale result before running guest code or reserving a job slot.
    pub fn check_disposal(
        &self,
        budget: &Budget,
        output: DisposalKey,
    ) -> Result<(), Fault<H::Error>> {
        self.check_disposal_key(budget, output)?;
        let ObjectKind::Promise(promise) = self.kind(output.id)? else {
            return Err(Fault::InvalidState);
        };
        if promise != jillclimb_jobs::Promise::unpublished_disposal(output.id) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn check_disposal_key(
        &self,
        budget: &Budget,
        output: DisposalKey,
    ) -> Result<(), Fault<H::Error>> {
        self.require_published()?;
        self.check_payer(budget)?;
        if self.cursor_owner != Some(output.heap) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Check both live rows in one writable loan after reservation. Keep
    /// the source and result private until the queue accepts their link.
    pub fn queue_disposal(
        &mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        source: ObjectId,
        output: DisposalKey,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.check_disposal_key(budget, output)?;
        self.check_jobs(jobs, budget)?;
        let from = offset(source.index())?;
        let to = offset(output.id.index())?;
        self.writable(from)?;
        self.writable(to)?;
        let slots = self.slots.write()?;
        budget.check(host)?;
        let [from, to] = slots
            .get_disjoint_mut([from, to])
            .map_err(|_| Fault::InvalidState)?;
        let from = from.object_mut(source)?;
        let to = to.object_mut(output.id)?;
        let (ObjectKind::Promise(mut promise), ObjectKind::Promise(mut result)) =
            (from.kind, to.kind)
        else {
            return Err(Fault::InvalidState);
        };
        if promise.id() != source {
            return Err(Fault::InvalidState);
        }
        let reaction = result
            .await_disposal(source, output.id)
            .ok_or(Fault::InvalidState)?;
        promise
            .edit_with(&RequestOwner(()), &mut self.jobs)
            .then(jobs, host, budget, reaction, to.realm)?;
        from.kind = ObjectKind::Promise(promise);
        to.kind = ObjectKind::Promise(result);
        Ok(())
    }

    /// A stored disposal reaction gets its result from the writable
    /// destination and its source from this heap. The job gate authenticates
    /// the queue and current head before the result can leave its phase.
    pub fn dispatch_disposal(
        &mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        job: jillclimb_jobs::QueuedReaction,
    ) -> Result<DisposalSettlement, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        use jillclimb_jobs::Reactions;

        self.require_published()?;
        self.check_jobs(jobs, budget)?;
        let Reactions::Dispose(dispose) = job.reactions() else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Promise(source) = self.kind(job.promise())? else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        if source.id() != job.promise() || job.promise() == dispose.output() {
            return Err(Fault::InvalidState);
        }
        let (to, owner) = self.object_and_queue(dispose.output())?;
        budget.check(host)?;
        if to.realm != job.context().realm {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::Promise(output) = &mut to.kind else {
            return Err(Fault::InvalidState);
        };
        output
            .edit_with(&RequestOwner(()), owner)
            .dispatch_disposal(&RequestOwner(()), jobs, host, budget, job, source)
    }

    /// A missing or throwing return method can settle only the fresh,
    /// still unlinked disposer selected by this heap.
    pub fn finish_disposal(
        &mut self,
        host: &H,
        budget: &mut Budget,
        output: DisposalKey,
        result: Result<(), Value>,
    ) -> Result<(), Fault<H::Error>> {
        self.check_disposal_key(budget, output)?;
        if let Err(reason) = result {
            self.check_value(reason)?;
            budget.check(host)?;
        }
        let to = self.object_mut(output.id)?;
        budget.check(host)?;
        let ObjectKind::Promise(promise) = &mut to.kind else {
            return Err(Fault::InvalidState);
        };
        if *promise != jillclimb_jobs::Promise::unpublished_disposal(output.id) {
            return Err(Fault::InvalidState);
        }
        *promise = jillclimb_jobs::Promise::completed(output.id, result);
        Ok(())
    }

    pub fn prototype(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        Ok(object.prototype.parent())
    }

    pub fn extensible(&self, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        Ok(object.prototype.extensible())
    }

    pub fn prevent_extensions(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        self.funded(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object_mut(id)?;
        budget.check(host)?;
        object.check_ordinary_elements()?;
        object.prototype.prevent_extensions();
        Ok(())
    }

    /// Even an explicit element count can go out of bounds on a
    /// resizable buffer. Resolve the view's own store before preventing extensions.
    pub fn prevent_typed_extensions(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        buffers: &jillclimb_buffers::Buffers<H>,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        self.funded(budget)?;
        let ObjectKind::TypedArray { buffer, view } = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let backing = self.alias_backing(buffer)?;
        let shape = self.buffer_shape(host, buffers, backing)?;
        budget.charge(host, Resource::Fuel, 1)?;
        // Host storage may reorder rows on a write. Check both immutable
        // links in the slice on which the transition will be committed.
        let index = offset(id.index())?;
        self.writable(index)?;
        let slots = self.slots.write()?;
        let wrapper = slots.get(offset(buffer.index())?).ok_or(Fault::Capacity)?;
        wrapper.check_index(buffer.index(), self.cursor_owner)?;
        if !matches!(&wrapper.0, Entry::Object(o) if o.kind == ObjectKind::ArrayBuffer(backing)) {
            return Err(Fault::InvalidState);
        }
        let object = slots
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .object_mut(id)?;
        budget.check(host)?;
        if object.kind != (ObjectKind::TypedArray { buffer, view }) {
            return Err(Fault::InvalidState);
        }
        if !view.is_fixed_length(shape) {
            return Ok(false);
        }
        object.prototype.prevent_extensions();
        Ok(true)
    }

    pub fn set_prototype(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<bool, Fault<H::Error>> {
        self.funded(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        if object.prototype.parent() == prototype {
            return Ok(true);
        }
        let expected = object.prototype;
        if !expected.extensible()
            || expected.flags().role == ObjectRole::Original(Intrinsic::ObjectPrototype)
        {
            return Ok(false);
        }
        // The host can replay an ancestor at its own index when opening
        // the write view. Keep this view borrowed through publication.
        let index = offset(id.index())?;
        self.writable(index)?;
        let slots = self
            .slots
            .write()?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let mut next = prototype;
        let mut remaining = slots.len();
        while let Some(parent) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            if parent == id {
                return Ok(false);
            }
            // No valid ordinary chain can visit more rows than the heap.
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            let Some(HeapSlot(Entry::Object(obj))) = slots.get(offset(parent.index())?) else {
                return Err(Fault::InvalidState);
            };
            if obj.id != parent || matches!(obj.kind, ObjectKind::Await { .. }) {
                return Err(Fault::InvalidState);
            }
            // OrdinarySetPrototypeOf stops at an exotic [[GetPrototypeOf]].
            if matches!(obj.kind, ObjectKind::Proxy { .. }) {
                break;
            }
            next = obj.prototype.parent();
        }
        let object = slots
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .object_mut(id)?;
        budget.check(host)?;
        object.require_ordinary_methods()?;
        if matches!(object.kind, ObjectKind::Await { .. }) || object.prototype != expected {
            return Err(Fault::InvalidState);
        }
        object.prototype.set_parent(prototype);
        Ok(true)
    }

    pub fn lookup(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        select(host, budget, self, id, key)?.ordinary()
    }

    /// Read a string property without interning a missing name. Stored
    /// properties use canonical keys. On a miss only virtual properties
    /// can exist, including on an inherited Array or String wrapper.
    pub fn lookup_units(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        units: &[u16],
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        select_named(host, budget, self, id, units)?.ordinary()
    }

    /// Read an own string property without interning a missing name.
    pub fn own_units(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        units: &[u16],
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        let key = self.find(host, budget, units)?;
        let name = Name::String(key, units);
        let object = self.object(id)?;
        let found = name.read_own(host, budget, self, id, object)?.ordinary()?;
        budget.check(host)?;
        Ok(found)
    }

    fn virtual_property(
        &self,
        kind: ObjectKind,
        units: &[u16],
    ) -> Result<Option<Descriptor>, Fault<Infallible>> {
        if let ObjectKind::Array { length, writable } = kind
            && units == LENGTH
        {
            return Ok(Some(length_descriptor(length, writable)));
        }
        if let ObjectKind::String(id) = kind {
            let text = self.string_view()?.get(id).ok_or(Fault::InvalidState)?;
            if units == LENGTH {
                return Ok(Some(length_descriptor(encode(text.len())?, false)));
            }
            if let Some(index) = array_index(units)
                && let Some(unit) = text.get(offset(index.get())?)
            {
                return Ok(Some(Descriptor {
                    configurable: false,
                    enumerable: true,
                    kind: Kind::Data {
                        value: Value::String(jillclimb_string_unit::id(*unit)),
                        writable: false,
                    },
                }));
            }
        }
        Ok(None)
    }

    pub fn own(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        self.read_own(host, budget, id, key)?.ordinary()
    }

    pub fn read_own(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<PropertyRead, Fault<H::Error>> {
        let object = self.object(id)?;
        if let (ObjectKind::ModuleNamespace { .. }, PropertyKey::String(name)) = (object.kind, key)
        {
            self.string(name)?;
            return self.read_export(host, budget, id, object, name);
        }
        if let Some(property) = self
            .locate(host, budget, id, object, key)
            .map_err(Fault::widen)?
        {
            Ok(PropertyRead::Present(property.descriptor))
        } else {
            Ok(PropertyRead::Absent)
        }
    }

    /// A global var is an own property. Offer its spelling from one
    /// checked view, without reading the property value or its prototype.
    pub fn nearby_global_name(
        &self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        realm: RealmId,
        fallback: usize,
        matches: impl FnMut(&mut Budget, &[u16]) -> Result<bool, Stop>,
    ) -> Result<Option<StringId>, Fault<H::Error>> {
        budget
            .spend(signal, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        self.global_scope(realm)?;
        self.strings()?
            .global_name(signal, budget, realm, fallback, matches)
            .map_err(Fault::widen)
    }

    /// Inspect stored own enumerable string properties, newest first. Count
    /// deleted and hidden slots too, so sparse output cannot bypass the
    /// host's inspection limit. Accessors have no directly readable value.
    pub fn visit_enumerable(
        &self,
        host: &H,
        id: ObjectId,
        max_slots: usize,
        mut visit: impl FnMut(&[u16], Option<Value>) -> ControlFlow<()>,
    ) -> Result<bool, Fault<H::Error>> {
        let object = self.object(id)?;
        if !matches!(object.kind, ObjectKind::Ordinary | ObjectKind::Array { .. }) {
            return Err(Fault::Unsupported);
        }
        let mut next = object.last();
        for _ in 0..max_slots {
            let Some(index) = next else {
                break;
            };
            if host.cancelled() {
                return Err(Fault::Cancelled);
            }
            let Entry::Property(property) = self.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            next = property.previous_for(id, index)?;
            let PropertyKey::String(name) = property.key else {
                continue;
            };
            let Some(Stored::Own(Descriptor {
                enumerable: true,
                kind,
                ..
            })) = property.stored
            else {
                continue;
            };
            let value = match kind {
                Kind::Data { value, .. } => {
                    self.check_value(value)?;
                    Some(value)
                }
                Kind::Accessor { .. } => None,
            };
            if visit(self.string(name)?, value).is_break() {
                return Ok(true);
            }
        }
        Ok(next.is_some())
    }

    /// Count all own keys without interning virtual names. This lets callers
    /// reserve their key snapshots before opening an unpublished batch.
    pub fn own_key_count(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<usize, Fault<H::Error>> {
        let keys = self.key_order(host, budget, id)?;
        self.key_count(host, budget, keys)
    }

    /// Read the current extent. Typed integer indices precede
    /// ordinary names and symbols and have no own length property.
    pub async fn typed_keys<'buffers>(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        buffers: &'buffers jillclimb_buffers::Buffers<H>,
    ) -> Result<(usize, ViewKeys<'buffers>), Fault<H::Error>>
    where
        H: jillclimb_buffers::BufferHost,
    {
        let object = self.object(id)?;
        let ObjectKind::TypedArray { buffer, view } = object.kind else {
            return Err(Fault::InvalidState);
        };
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        self.check_payer(budget)?;
        let shape = self.buffer_shape(host, buffers, self.alias_backing(buffer)?)?;
        let owner = self.cursor_owner.ok_or(Fault::InvalidState)?;
        budget.charge_fuel(host, 1).await?;
        let units = encode(view.length(shape))?;
        let stored = StoredViewKeys {
            id,
            next: object.last(),
        };
        let mut scan = stored;
        let mut names_end = units;
        let mut end = units;
        while let Some(key) = pin!(scan.next(host, budget, self)).await? {
            if matches!(key, PropertyKey::String(_)) {
                names_end = names_end.checked_add(1).ok_or(Fault::Overflow)?;
            }
            end = end.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok((
            offset(end)?,
            ViewKeys {
                buffers: core::marker::PhantomData,
                owner,
                stored,
                indices: 0..units,
                names: units..names_end,
                symbols: names_end..end,
            },
        ))
    }

    pub async fn own_key_count_funded(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<usize, Fault<H::Error>> {
        let mut keys = self.key_order(host, budget, id)?;
        let mut count = keys.virtual_count()?;
        while keys.exports.is_some() || keys.head.is_some() {
            budget.charge_fuel(host, 1).await?;
            keys.count_one(self, &mut count)?;
        }
        Ok(count)
    }

    fn key_count(
        &self,
        host: &H,
        budget: &mut Budget,
        mut keys: KeyOrder,
    ) -> Result<usize, Fault<H::Error>> {
        let mut count = keys.virtual_count()?;
        while keys.exports.is_some() || keys.head.is_some() {
            budget.charge(host, Resource::Fuel, 1)?;
            keys.count_one(self, &mut count)?;
        }
        Ok(count)
    }

    /// Create an ordered cursor. Collect its keys before mutating the
    /// object or running guest code that could change its properties.
    pub fn own_keys(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<OwnKeys<'static>, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let order = self.key_order(host, budget, id)?;
        let owner = self.identify_cursors()?;
        Ok(OwnKeys::new(owner, order))
    }

    /// Find a stored array index without detaching a cursor.
    pub fn stored_index(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        bound: IndexBound,
    ) -> Result<Option<u32>, Fault<H::Error>> {
        self.key_order(host, budget, id)?
            .stored_index(host, budget, self, bound)
    }

    fn key_order(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<KeyOrder, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object(id)?;
        object.check_ordinary_elements()?;
        let virtual_length = matches!(
            object.kind,
            ObjectKind::Array { .. } | ObjectKind::String(_)
        );
        let units = if let ObjectKind::String(text) = object.kind {
            encode(self.string(text)?.len())?
        } else {
            0
        };
        let exports = if matches!(object.kind, ObjectKind::ModuleNamespace { .. }) {
            object.cell_head()?.map(NonZeroU32::get)
        } else {
            None
        };
        Ok(KeyOrder {
            id,
            exports,
            head: object.last(),
            after: None,
            virtual_length,
            unit: 0,
            units,
        })
    }

    /// Private list and enumeration tokens are linear: verified code
    /// cannot copy one between registers. Claim them in the unpublished
    /// heap only after every register has passed its producer checks.
    pub fn claim_parked_token(&mut self, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        let slot = self.slot_mut(offset(id.index())?)?;
        if let Entry::ForIn(_, _, token) | Entry::Argument { token, .. } = slot {
            return Ok(!core::mem::replace(&mut token.claimed, true));
        }
        Ok(true)
    }

    /// Cursor identities never resolve as guest object references.
    pub fn for_in(&self, id: ForInId) -> Result<ForIn, Fault<H::Error>> {
        let Entry::ForIn(state, ..) = self.slot(id.0)? else {
            return Err(Fault::InvalidState);
        };
        Ok(state)
    }

    /// Traversal must stay within this iterator's private, acyclic lists.
    pub fn for_in_key(
        &self,
        owner: ForInId,
        id: ForInKeyId,
        list: ForInList,
    ) -> Result<ForInKey, Fault<H::Error>> {
        let Entry::ForInKey(key, ..) = self.slot(id.0)? else {
            return Err(Fault::InvalidState);
        };
        if !key.belongs_to(owner, id, list) {
            return Err(Fault::InvalidState);
        }
        self.string(key.name)?;
        Ok(key)
    }

    /// Copy an Array to an unpublished argument window when the newest
    /// properties are consecutive own data indices covering the whole list.
    /// Those indices shadow every prototype. A miss leaves the window intact
    /// for ordered Get operations. On a fault the caller discards the window.
    pub fn try_copy_dense_array(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        window: &mut [Value],
    ) -> Result<bool, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object(id)?;
        let ObjectKind::Array { length, .. } = object.kind else {
            return Ok(false);
        };
        if offset(length)? != window.len() {
            return Ok(false);
        }
        let slots = self.slots()?;
        let units = self.units()?;
        let property = |index| {
            let Some(HeapSlot(Entry::Property(p))) = slots.get(offset(index)?) else {
                return Err(Fault::InvalidState);
            };
            Ok(p)
        };
        let mut next = object.last();
        for expected in ArrayIndex::below(length).rev() {
            budget.charge(host, Resource::Fuel, 1)?;
            let Some(index) = next else {
                return Ok(false);
            };
            let p = property(index)?;
            next = p.previous_for(id, index)?;
            if p.array_index(slots, units)? != Some(expected) {
                return Ok(false);
            }
            let Some(Stored::Own(Descriptor {
                kind: Kind::Data { value, .. },
                ..
            })) = p.stored
            else {
                return Ok(false);
            };
            self.check_value(value)?;
        }
        // Both passes use the same immutable slot view. No guest effects
        // intervene and the destination never contains observable storage.
        budget.charge(host, Resource::Fuel, window.len())?;
        let mut next = object.last();
        for dest in window.iter_mut().rev() {
            budget.check(host)?;
            let p = property(next.ok_or(Fault::InvalidState)?)?;
            let Some(Stored::Own(Descriptor {
                kind: Kind::Data { value, .. },
                ..
            })) = p.stored
            else {
                return Err(Fault::InvalidState);
            };
            next = p.previous();
            *dest = value;
        }
        budget.check(host)?;
        Ok(true)
    }

    fn locate(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
        object: Object,
        key: PropertyKey,
    ) -> Result<Option<Located>, Fault<Infallible>> {
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        object.require_ordinary_methods()?;
        let name = Name::known(self, key)?;
        let candidate = name.probe(self, object.kind)?;
        self.locate_candidate(host, budget, owner, object, candidate)
    }

    fn locate_candidate(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
        object: Object,
        candidate: PropertySource,
    ) -> Result<Option<Located>, Fault<Infallible>> {
        let key = match candidate {
            PropertySource::Indexed(_) => return Err(Fault::Unsupported),
            PropertySource::Absent => return Ok(None),
            PropertySource::Virtual(descriptor) => {
                return Ok(Some(Located {
                    index: None,
                    descriptor,
                }));
            }
            PropertySource::Stored(key) => key,
        };
        if object.last().is_none() {
            return Ok(None);
        }
        // Keep one checked view through lookup and mapped parameter reads.
        let slots = self.slots()?;
        let Some((index, found)) = Property::search(slots, owner, object.last(), key, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })?
        else {
            return Ok(None);
        };
        Ok(Some(Located {
            index: Some(index),
            descriptor: found
                .descriptor(slots, index, self.cursor_owner)?
                .ok_or(Fault::InvalidState)?,
        }))
    }

    /// Install an own property without invoking inherited setters.
    pub fn define(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
        descriptor: Partial,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.writable(offset(id.index())?)?;
        let object = self.object(id)?;
        if matches!(object.kind, ObjectKind::ModuleNamespace { .. })
            && matches!(key, PropertyKey::String(_))
        {
            let Some(current) = self.own(host, budget, id, key)? else {
                return Ok(false);
            };
            let Kind::Data { value, .. } = current.kind else {
                return Err(Fault::InvalidState);
            };
            self.check_descriptor(descriptor.complete())?;
            budget.check(host)?;
            return Ok(jillclimb_namespace::compatible(value, descriptor));
        }
        let current = self
            .locate(host, budget, id, object, key)
            .map_err(Fault::widen)?;
        if matches!(object.kind, ObjectKind::Array { .. })
            && matches!(current, Some(Located { index: None, .. }))
        {
            return self.define_length(host, budget, id, object, descriptor);
        }
        self.check_descriptor(descriptor.complete())?;
        if let Some(current) = current {
            // Reject incompatible changes without requesting writable storage.
            if !current.descriptor.configurable
                && redefine(descriptor, current.descriptor).is_none()
            {
                return Ok(false);
            }
            if let Some(index) = current.index {
                let publish = self
                    .property_update(id, key, index)?
                    .redefinition(descriptor)
                    .ok_or(Fault::InvalidState)?;
                budget.check(host)?;
                publish();
            } else {
                budget.check(host)?;
            }
            return Ok(true);
        }
        if !object.prototype.extensible() {
            return Ok(false);
        }
        self.insert_property(host, budget, object, key, descriptor.complete())
            .map_err(Fault::widen)
    }

    /// Installing a new property may update a writable virtual length.
    /// Publish both changes through one checked storage view.
    fn insert_property(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        object: Object,
        key: PropertyKey,
        updated: Descriptor,
    ) -> Result<bool, Fault<Infallible>> {
        let id = object.id;
        let position = self.slot_count_compact()?;
        let mut property = Property {
            place: PropertyPlace::published(position, object.last())?,
            run_peer: position,
            owner: id,
            key,
            stored: Some(Stored::Own(updated)),
            links: Links::EMPTY,
        };
        let target = if let ObjectKind::Array { length, writable } = object.kind
            && let PropertyKey::String(name) = key
            && let Some(index) =
                array_index(self.string_view()?.get(name).ok_or(Fault::InvalidState)?)
            && index.get() >= length
        {
            if !writable {
                return Ok(false);
            }
            let units: &[u16] = self.units.read()?;
            let units = units.get(..self.cursor.units).ok_or(Fault::Capacity)?;
            let slots = self.slots.write()?;
            let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
            if property.grow_index(host, budget, slots, units, length, index)? {
                return Ok(true);
            }
            PropertyTarget::Extend { length, index }
        } else {
            property.links = Property::links(self.slots()?, id, object.last(), key, || {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
            })?;
            PropertyTarget::Current(IndexLayout::of(&object.kind))
        };
        self.link_entry(host, budget, Append::Property { property, target })?;
        Ok(true)
    }

    /// Publish the new list head and its storage in one checked write.
    fn link_entry(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        append: Append<'_>,
    ) -> Result<(), Fault<Infallible>> {
        let id = append.owner();
        let index = self.cursor.slots;
        let head = NonZeroU32::new(encode(index)?).ok_or(Fault::InvalidState)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let [obj, prop] = slots
            .get_disjoint_mut([offset(id.index())?, index])
            .map_err(|_| Fault::Capacity)?;
        let obj = obj.object_mut(id)?;
        budget.poll(host).map_err(Stop::fault)?;
        prop.0 = append.link(obj, head)?;
        self.cursor.slots = next;
        Ok(())
    }

    /// Set an Array's virtual length after checking numeric bounds. Ordinary
    /// Set rejects even an unchanged value when the length is read-only.
    pub fn set_array_length(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        length: u32,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.writable(offset(id.index())?)?;
        let object = self.object(id)?;
        let ObjectKind::Array { writable, .. } = object.kind else {
            return Err(Fault::InvalidState);
        };
        if !writable {
            return Ok(false);
        }
        let descriptor = Partial::value(Value::Number(f64::from(length)));
        self.define_length(host, budget, id, object, descriptor)
    }

    /// The VM must already have performed both observable numeric
    /// conversions and thrown any required guest `RangeError`.
    fn define_length(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        object: Object,
        descriptor: Partial,
    ) -> Result<bool, Fault<H::Error>> {
        let Some(change) = ArrayLengthChange::parse(id, &object, descriptor)? else {
            return Ok(false);
        };
        let length = change.length;
        let old = change.old;
        if length < old {
            // Array.prototype.pop deletes the last own index before setting
            // length. A one-element shrink across a hole needs no scan of
            // earlier properties or tombstones.
            let hole = length.checked_add(1) == Some(old)
                && match self.find_index(host, budget, length)? {
                    None => true,
                    Some(key) => self
                        .locate(host, budget, id, object, PropertyKey::String(key))
                        .map_err(Fault::widen)?
                        .is_none(),
                };
            if !hole {
                return self.truncate(host, budget, change);
            }
        }
        let publish = change.prepare(self.object_mut(id)?)?;
        budget.check(host)?;
        publish();
        Ok(true)
    }

    /// `ArraySetLength` deletes indices in descending order. An ordinary
    /// array cannot observe intermediate deletion steps. Find the highest
    /// blocker first, then delete all indices above it without visiting holes.
    fn truncate(
        &mut self,
        host: &H,
        budget: &mut Budget,
        mut change: ArrayLengthChange,
    ) -> Result<bool, Fault<H::Error>> {
        let id = change.id;
        let requested = change.length;
        let units: &[u16] = self.units.read()?;
        let units = units.get(..self.cursor.units).ok_or(Fault::Capacity)?;
        let slots = self.slots.write()?;
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let start = offset(id.index())?;
        let mut object = *slots
            .get_mut(start)
            .ok_or(Fault::InvalidState)?
            .object_mut(id)?;
        let mut next = object.last();
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 2)?;
            let Entry::Property(p) = slots.get(offset(index)?).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            next = p.previous_for(id, index)?;
            if let Some(n) = p.array_index(slots, units)?
                && n.get() >= change.length
                && matches!(
                    p.stored,
                    Some(Stored::Own(Descriptor {
                        configurable: false,
                        ..
                    }))
                )
            {
                change.length = n.required_length();
            }
        }
        let length = change.length;
        let head = object.last();
        let publish = change.prepare(&mut object)?;
        budget.check(host)?;
        // Preflight checked and charged both passes through this same view.
        // Rebuild runs in place. Keys and lookup links stay unchanged.
        let mut last = head.unwrap_or_else(|| id.index());
        let mut next = head;
        while let Some(index) = next {
            let pos = offset(index)?;
            let Entry::Property(mut p) = slots.get(pos).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            next = p.previous();
            if p.array_index(slots, units)?
                .is_some_and(|n| n.get() >= length)
            {
                p.stored = None;
                slots.get_mut(pos).ok_or(Fault::InvalidState)?.0 = Entry::Property(p);
            }
            if p.stored.is_some() {
                PropertyRun { first: index, last }.link(slots, id)?;
                last = p.previous_or_owner();
            }
        }
        PropertyRun {
            first: id.index(),
            last,
        }
        .link(slots, id)?;
        publish();
        slots.get_mut(start).ok_or(Fault::InvalidState)?.0 = Entry::Object(object);
        Ok(length == requested)
    }

    fn check_descriptor(&self, descriptor: Descriptor) -> Result<(), Fault<H::Error>> {
        match descriptor.kind {
            Kind::Data { value, .. } => self.check_value(value),
            Kind::Accessor { get, set } => {
                for id in [get, set].into_iter().flatten() {
                    if !self.kind(id)?.is_callable() {
                        return Err(Fault::InvalidState);
                    }
                }
                Ok(())
            }
        }
    }

    /// Check references into this heap. The realm separately checks external
    /// stores, including the canonical integer store, before accepting input.
    pub fn check_value(&self, value: Value) -> Result<(), Fault<H::Error>> {
        match value {
            Value::Object(id) => {
                self.object(id)?;
            }
            Value::String(id) => {
                self.string(id)?;
            }
            Value::Symbol(id) => {
                self.symbol(id)?;
            }
            Value::Null
            | Value::Undefined
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::BigInt(_) => {}
        }
        Ok(())
    }

    pub fn delete(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_payer(budget)?;
        let object = self.object(id)?;
        if matches!(object.kind, ObjectKind::ModuleNamespace { .. })
            && matches!(key, PropertyKey::String(_))
        {
            return Ok(!self.read_own(host, budget, id, key)?.is_present());
        }
        let Some(Located { index, descriptor }) = self
            .locate(host, budget, id, object, key)
            .map_err(Fault::widen)?
        else {
            return Ok(true);
        };
        if !descriptor.configurable {
            return Ok(false);
        }
        let index = index.ok_or(Fault::InvalidState)?;
        self.writable(offset(id.index())?)?;
        let slots = self.slots.write()?;
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let p = Property::at(slots, id, index)?;
        let (Stored::Own(Descriptor { configurable, .. }) | Stored::Mapped { configurable, .. }) =
            p.stored.ok_or(Fault::InvalidState)?;
        if p.key != key || !configurable {
            return Err(Fault::InvalidState);
        }
        let before = PropertyRun::ending_at(slots, id, p.previous_or_owner())?;
        let last = p.run_peer;
        if last != index && PropertyRun::ending_at(slots, id, last)?.first != index {
            return Err(Fault::InvalidState);
        }
        let merged = PropertyRun { last, ..before };
        budget.check(host)?;
        Property::at_mut(slots, index)?.stored = None;
        merged.link(slots, id)?;
        Ok(true)
    }

    /// Begin the only consecutive group of parameter cells for this invocation.
    /// Earlier owners cannot be reopened, even after all indices detach.
    pub fn parameter_map(
        &mut self,
        owner: ObjectId,
        scope: u32,
    ) -> Result<ParameterMap<'_, H>, Fault<H::Error>> {
        let scope = NonZeroU32::new(scope).ok_or(Fault::InvalidState)?;
        self.writable(offset(owner.index())?)?;
        if self
            .cursor
            .last_parameter
            .is_some_and(|last| owner.index() <= last.index())
            || !matches!(self.kind(owner)?, ObjectKind::Arguments { mapped: true })
        {
            return Err(Fault::InvalidState);
        }
        Ok(ParameterMap {
            heap: self,
            owner,
            scope,
        })
    }

    /// Reserve the namespace identity before attaching any exports so that
    /// modules may refer to their own or each other's namespaces.
    pub async fn create_namespace(
        &mut self,
        host: &H,
        budget: &mut Budget,
        program: u32,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let tag = PropertyKey::Symbol(self.well_known(WellKnownSymbol::ToStringTag)?);
        pin!(self.reserve(host, budget, 3, jillclimb_namespace::TAG.len())).await?;
        let mut batch = self.batch();
        let text = batch.intern(host, budget, &jillclimb_namespace::TAG)?;
        let object = batch.create_object(host, budget, ObjectKind::Ordinary, None)?;
        let desc = Partial::value(Value::String(text));
        if !batch.define(host, budget, object, tag, desc)? {
            return Err(Fault::InvalidState);
        }
        batch.prevent_extensions(host, budget, object)?;
        let destination = batch.object_mut(object)?;
        if destination.kind != ObjectKind::Ordinary || destination.cell_head()?.is_some() {
            return Err(Fault::InvalidState);
        }
        destination.kind = ObjectKind::ModuleNamespace { program };
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }

    /// Attach a smaller key to an unpublished shell during instantiation.
    /// The list is immutable once a module body can observe the namespace.
    pub fn prepend_export(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        name: StringId,
        target: NamespaceTarget,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.writable(offset(owner.index())?)?;
        let original = self.object(owner)?;
        let exports = original.cell_head()?.map(NonZeroU32::get);
        let ObjectKind::ModuleNamespace { .. } = original.kind else {
            return Err(Fault::InvalidState);
        };
        self.namespace_value(target)?;
        let text = self.string(name)?;
        if let Some(head) = exports {
            let first = self.namespace_entry(owner, head)?;
            if !jillclimb_namespace::precedes(text, self.string(first.name)?, || {
                budget.charge(host, Resource::Fuel, 1)
            })? {
                return Err(Fault::InvalidState);
            }
        }
        let index = self.cursor.slots;
        let slot = self.capture_slot()?;
        let place = self.parked_place()?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let [object, entry] = slots
            .get_disjoint_mut([offset(owner.index())?, index])
            .map_err(|_| Fault::Capacity)?;
        let object = object.object_mut(owner)?;
        budget.check(host)?;
        if object.kind != original.kind || object.cell_head()? != original.cell_head()? {
            return Err(Fault::InvalidState);
        }
        object.prepend_cell(slot.get())?;
        entry.0 = Entry::Namespace(
            place,
            jillclimb_namespace::Export {
                owner,
                name,
                target,
                next: exports,
            },
        );
        self.cursor.slots = next;
        Ok(())
    }

    // Keep namespace traversal off the native stack used by ordinary setters.
    fn read_export(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        object: Object,
        name: StringId,
    ) -> Result<PropertyRead, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut exports = object.cell_head()?.map(NonZeroU32::get);
        while let Some(index) = exports {
            budget.charge(host, Resource::Fuel, 1)?;
            let entry = self.namespace_entry(id, index)?;
            if entry.name == name {
                let value = self.namespace_value(entry.target)?;
                budget.check(host)?;
                return Ok(PropertyRead::export(value));
            }
            exports = entry.next;
        }
        Ok(PropertyRead::Absent)
    }

    fn namespace_value(&self, target: NamespaceTarget) -> Result<Option<Value>, Fault<H::Error>> {
        match target {
            NamespaceTarget::Cell(id) => self.export(id),
            NamespaceTarget::Namespace(id) => {
                if !matches!(self.kind(id)?, ObjectKind::ModuleNamespace { .. }) {
                    return Err(Fault::InvalidState);
                }
                Ok(Some(Value::Object(id)))
            }
        }
    }

    fn namespace_entry(
        &self,
        owner: ObjectId,
        index: u32,
    ) -> Result<jillclimb_namespace::Export, Fault<H::Error>> {
        let Entry::Namespace(_, entry) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        if entry.owner != owner
            || index <= owner.index()
            || entry.next.is_some_and(|id| id >= index)
        {
            return Err(Fault::InvalidState);
        }
        Ok(entry)
    }

    /// A module binding without a value is still in the temporal dead zone.
    pub fn export(&self, id: ExportId) -> Result<Option<Value>, Fault<H::Error>> {
        Ok(self.export_cell(id)?.value)
    }

    pub fn export_owner(&self, id: ExportId) -> Result<u32, Fault<H::Error>> {
        Ok(self.export_cell(id)?.owner.get())
    }

    fn export_cell(&self, id: ExportId) -> Result<ExportCell, Fault<H::Error>> {
        let Entry::Export(_, cell) = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        cell.at(id.index())
    }

    /// Take the owner and value from the same host view.
    pub fn owned_export(&self, id: ExportId, owner: u32) -> Result<Option<Value>, Fault<H::Error>> {
        Ok(self.export_cell(id)?.owned_by(owner)?.value)
    }

    /// Authorize initialization or assignment against one direct binding.
    pub fn edit_export(
        &mut self,
        id: ExportId,
        owner: u32,
    ) -> Result<ExportEdit<'_, H>, Fault<H::Error>> {
        let cell = self.export_cell(id)?.owned_by(owner)?;
        Ok(ExportEdit {
            heap: self,
            id,
            owner: cell.owner,
            initialized: cell.value.is_some(),
        })
    }

    /// Every cell, including detached ones, must have a unique binding.
    pub const fn parameter_count(&self) -> u32 {
        self.cursor.parameters
    }

    /// Check permanent provenance independently of the mutable descriptor.
    pub fn parameter_site(&self, id: ParameterId) -> Result<ParameterSite, Fault<H::Error>> {
        let Entry::Parameter(cell) = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        let cell = cell.read(id.index())?;
        let Entry::Property(p) = self.slot(cell.property)? else {
            return Err(Fault::InvalidState);
        };
        let index = p
            .array_index(self.slots()?, self.units()?)?
            .ok_or(Fault::InvalidState)?;
        Ok(ParameterSite {
            scope: cell.scope,
            owner: p.owner,
            index: index.get(),
        })
    }

    /// A single unresolved alias is enough to start checking a function.
    pub fn pending_parameter(&self, slot: u32) -> Result<Option<(u32, u32)>, Fault<H::Error>> {
        let Entry::Parameter(
            cell @ ParameterCell {
                alias:
                    Some(Alias {
                        key: [_, program, function],
                        checked: false,
                        ..
                    }),
                ..
            },
        ) = self.slot(slot)?
        else {
            return Ok(None);
        };
        cell.read(slot)?;
        Ok(Some((program, function)))
    }

    pub fn parameter(&self, id: ParameterId) -> Result<Value, Fault<H::Error>> {
        Ok(parameter(self.slots()?, id, self.cursor_owner)?.value)
    }

    pub fn set_parameter(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ParameterId,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.check_value(value)?;
        let Entry::Parameter(current) = self.slot_mut(offset(id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        let current = current.value_mut(id)?;
        budget.check(host)?;
        *current = value;
        Ok(())
    }

    fn property_update(
        &mut self,
        owner: ObjectId,
        key: PropertyKey,
        index: u32,
    ) -> Result<PropertyUpdate<'_>, Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        self.writable(offset(index)?)?;
        let slots = self.slots.write()?;
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        PropertyUpdate::resolve(slots, owner, key, index, self.cursor_owner)
    }

    fn attach_parameter(
        &mut self,
        owner: ObjectId,
        key: PropertyKey,
        index: u32,
        id: ParameterId,
        expected: Value,
    ) -> Result<(), Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        let Entry::Property(property) = self.slot_mut(offset(index)?)? else {
            return Err(Fault::InvalidState);
        };
        property.previous_for(owner, index)?;
        if property.key != key {
            return Err(Fault::InvalidState);
        }
        let Some(Stored::Own(Descriptor {
            kind: Kind::Data {
                writable: true,
                value,
            },
            configurable,
            enumerable,
        })) = property.stored
        else {
            return Err(Fault::InvalidState);
        };
        if !value.same_value(expected) {
            return Err(Fault::InvalidState);
        }
        property.stored = Some(Stored::Mapped {
            id,
            configurable,
            enumerable,
        });
        Ok(())
    }
}

impl<H: HeapHost> Heap<H> {
    /// Count occupied slots and pages of UTF-16 for the collection threshold.
    /// Spare arena capacity can be reused and should not raise the threshold.
    pub const fn gc_weight(&self) -> usize {
        self.cursor.slots.saturating_add(self.cursor.units >> 6)
    }

    /// Intrinsics and registries have realm lifetime. Field definitions and
    /// properties live with their owners, regardless of insertion order.
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult<HeapTrace<'_, H>> {
        if self.has_work() || self.floor.is_some() || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
        let owner = match self.cursor_owner {
            Some(owner) => owner.0,
            None => H::KEY_FRAMES.0.issue().ok_or(Fault::Overflow)?,
        };
        let key = gc.bind(Space::Heap, self.cursor.slots)?;
        gc.cursor_owner(owner)?;
        self.jobs.gc(gc)?;
        // Intercepted iterator reads require these spellings even if no
        // ordinary property holds the name. Restore checks the same set.
        if matches!(
            self.slots()?.first(),
            Some(HeapSlot(Entry::Root(_) | Entry::CompactRoots(_)))
        ) {
            let strings = self.string_view()?;
            for field in IteratorField::METHODS
                .into_iter()
                .chain(IteratorField::RESULTS)
            {
                let Placement::Existing(id) =
                    strings.find_by(None, field.units(), |_| gc.check())?
                else {
                    return Err(Fault::InvalidState);
                };
                gc.string(id)?;
            }
        }
        for (i, slot) in self.slots()?.iter().enumerate() {
            gc.check()?;
            let id = encode(i)?;
            slot.check_index(id, self.cursor_owner)?;
            match slot.0 {
                Entry::VacantRoot(_)
                | Entry::Root(_)
                | Entry::CompactRoots(_)
                | Entry::Realm(_)
                | Entry::RegisteredSymbol(..)
                | Entry::RegExpHead(..)
                | Entry::RegExpTail(..) => {
                    gc.index(Space::Heap, id)?;
                }
                Entry::Template { site, .. } => {
                    gc.attach(Space::Heap, id, Space::Program, site.program)?
                }
                Entry::Property(p) if p.stored.is_some() => {
                    gc.attach(Space::Heap, id, Space::Heap, p.owner.index())?;
                }
                Entry::ClassField(link) => {
                    gc.attach(Space::Heap, id, Space::Heap, link.field.class.index())?
                }
                Entry::Object(object) => {
                    if let ObjectKind::ArrayBuffer(buffer) = object.kind {
                        gc.link(Space::Buffer, buffer.index(), Space::Heap, id)?;
                    } else if let ObjectKind::PromiseFunction(
                        jillclimb_jobs::Function::RejectElement(primary),
                    ) = object.kind
                    {
                        gc.link(Space::Heap, primary.index(), Space::Heap, id)?;
                    } else if let ObjectKind::Promise(p) = object.kind
                        && (p.waiter().is_some()
                            || (!p.handled()
                                && matches!(
                                    p.result(),
                                    Some(jillclimb_jobs::Settlement::Rejected(_))
                                )))
                    {
                        gc.index(Space::Heap, id)?;
                    }
                }
                Entry::Empty
                | Entry::Pending(..)
                | Entry::Ranked(_)
                | Entry::Indexed { .. }
                | Entry::NamespaceOwner { .. }
                | Entry::Visits(_)
                | Entry::Unindexed(_)
                | Entry::BoundReceiver { .. }
                | Entry::BoundArgument(..)
                | Entry::JointItem(..)
                | Entry::Argument { .. }
                | Entry::DurationTail(..)
                | Entry::FinalizationCell { .. }
                | Entry::String { .. }
                | Entry::Symbol(..)
                | Entry::WellKnown { .. }
                | Entry::Resource { .. }
                | Entry::Property(_)
                | Entry::Namespace(..)
                | Entry::Parameter(..)
                | Entry::Private(..)
                | Entry::Export(..)
                | Entry::ForIn(..)
                | Entry::ForInKey(..) => {}
            }
        }
        Ok(HeapTrace { heap: self, key })
    }

    /// Rebuild lookup chains in allocation order. A detached parameter can
    /// keep its deleted property alive, but ordinary tombstones are omitted.
    fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &Budget, started: &mut bool) -> GcResult {
        self.check_funding(budget)?;
        // External pending operations carry positions, not GC roots.
        // Never let one authorize a slot reused after relocation.
        let previous_owner = self.cursor_owner;
        let owner = match previous_owner {
            Some(old) => Some(HeapIdentity(gc.cursor_owner(old.0)?)),
            None => None,
        };
        let mut cursor = self.cursor;
        cursor.slots = 0;
        cursor.parameters = 0;
        cursor.last_parameter = None;
        cursor.last_registration = None;
        cursor.last_capture = None;
        cursor.owns_tail = false;
        cursor.last_string = None;
        cursor.roots = StringRoots::EMPTY;
        cursor.last_template = None;
        cursor.last_field = None;
        if cursor.realm != RealmId::PRIMARY {
            cursor.realm = RealmId::new(gc.index(Space::Heap, cursor.realm.index())?);
        }
        if let Some((realm, scope)) = &mut cursor.last_global {
            if *realm != RealmId::PRIMARY {
                *realm = RealmId::new(
                    gc.mapped(Space::Heap, realm.index())?
                        .ok_or(Fault::InvalidState)?,
                );
            }
            trace_nonzero(gc, Space::Environment, scope)?;
        }
        let slots = self
            .slots
            .write_polled(|| gc.poll())?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        // Hold both admitted loans before moving either half of a string.
        let units = self
            .units
            .write_polled(|| gc.poll())?
            .get_mut(..cursor.units)
            .ok_or(Fault::Capacity)?;
        for old in 0..slots.len() {
            gc.check()?;
            let id = encode(old)?;
            let Some(dest) = gc.mapped(Space::Heap, id)? else {
                continue;
            };
            if offset::<Infallible>(dest)? != cursor.slots {
                return Err(Fault::InvalidState);
            }
            let source = slots.get(old).ok_or(Fault::Capacity)?;
            source.check_index(id, previous_owner)?;
            let mut entry = source.0;
            entry.trace(id, dest, gc, previous_owner, self.cursor.last_global)?;
            match &mut entry {
                Entry::Object(object) => {
                    if self
                        .cursor
                        .last_capture
                        .is_some_and(|last| id <= last.index())
                    {
                        cursor.last_capture = Some(ObjectId::new(dest));
                    }
                    if matches!(
                        object.kind,
                        ObjectKind::HostFunction(..) | ObjectKind::HostMethod { .. }
                    ) {
                        object.kind.place_host(owner.ok_or(Fault::InvalidState)?.0);
                        cursor.owns_tail = true;
                    }
                    object.id = ObjectId::new(dest);
                    object.last = None;
                }
                Entry::Property(property) => {
                    let slot = slots
                        .get_mut(offset(property.owner.index())?)
                        .ok_or(Fault::InvalidState)?;
                    let object = slot.object_mut(property.owner)?;
                    let prev = object
                        .last
                        .replace(NonZeroU32::new(dest).ok_or(Fault::InvalidState)?);
                    // The owner link changes before storing this property.
                    *started = true;
                    property.place = PropertyPlace::published(dest, prev.map(NonZeroU32::get))?;
                    property.rebuild_run(slots, dest)?;
                    property.links = Property::links(
                        slots,
                        property.owner,
                        property.previous(),
                        property.key,
                        || gc.check(),
                    )?;
                }
                Entry::ClassField(link) => link.previous = cursor.last_field.replace(dest),
                Entry::Template { previous, .. } => *previous = cursor.last_template.replace(dest),
                Entry::Parameter(cell) => {
                    cursor.owns_tail = true;
                    cell.arena = owner.ok_or(Fault::InvalidState)?;
                    cursor.last_parameter = Some(cell.id);
                    cursor.parameters = cursor.parameters.checked_add(1).ok_or(Fault::Overflow)?;
                }
                Entry::VacantRoot(vacancy) => {
                    vacancy.check(previous_owner, id)?;
                    *vacancy = RootVacancy::new(owner.ok_or(Fault::InvalidState)?, dest);
                }
                Entry::Realm(link) => {
                    let (realm, scope) = link.resolve(previous_owner, cursor.last_global, dest)?;
                    *link = GlobalLink::committed(owner.ok_or(Fault::InvalidState)?, realm, scope);
                }
                Entry::RegisteredSymbol(symbol, _, previous, _) => {
                    *previous = cursor.last_registration.replace(*symbol);
                }
                Entry::BoundReceiver { place, .. }
                | Entry::Export(place, _)
                | Entry::Namespace(place, _)
                | Entry::BoundArgument(place, _)
                | Entry::JointItem(_, _, place)
                | Entry::ForInKey(_, _, place)
                | Entry::ForIn(_, _, ParkedToken { place, .. })
                | Entry::Argument {
                    token: ParkedToken { place, .. },
                    ..
                } => {
                    cursor.owns_tail = true;
                    *place = ParkedPlace {
                        owner: owner.ok_or(Fault::InvalidState)?,
                        index: dest,
                    };
                }
                Entry::Empty
                | Entry::Pending(..)
                | Entry::Ranked(_)
                | Entry::Indexed { .. }
                | Entry::NamespaceOwner { .. }
                | Entry::Visits(_)
                | Entry::Unindexed(_)
                | Entry::Root(_)
                | Entry::CompactRoots(_)
                | Entry::RegExpHead(..)
                | Entry::RegExpTail(..)
                | Entry::DurationTail(..)
                | Entry::String { .. }
                | Entry::Symbol(..)
                | Entry::WellKnown { .. }
                | Entry::Private(..) => {}
                Entry::Resource { arena, .. } | Entry::FinalizationCell { arena, .. } => {
                    cursor.owns_tail = true;
                    *arena = owner.ok_or(Fault::InvalidState)?;
                }
            }
            if let Entry::ClassField(FieldLink { slot, .. })
            | Entry::Template { slot, .. }
            | Entry::RegExpHead(slot, _)
            | Entry::RegExpTail(slot, _)
            | Entry::DurationTail(slot, _) = &mut entry
            {
                *slot = NonZeroU32::new(dest).ok_or(Fault::InvalidState)?;
            }
            slots.get_mut(cursor.slots).ok_or(Fault::Capacity)?.0 = entry;
            *started = true;
            cursor.slots = cursor.slots.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let live = slots.get_mut(..cursor.slots).ok_or(Fault::Capacity)?;
        compact_strings(live, units, &mut cursor, owner.as_ref(), gc)?;
        // An active external waiter pins the heap. After compaction the
        // next promise can start at the first free slot. Its queue token
        // must still exceed every registration this enrollment has retired.
        let floor = encode(cursor.slots)?.saturating_sub(1);
        self.wait_origin = self.last_wait.saturating_sub(floor);
        self.cursor_owner = owner;
        self.cursor = cursor;
        self.jobs.gc(gc)
    }
}

impl<H: HeapHost> Heap<H> {
    /// Retain allocation sizes for identical future growth and metering, but
    /// never export unpublished slots, units, or internal chain links.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        if self.floor.is_some() || self.has_work() {
            return Err(SnapshotError::Busy);
        }
        // Callable realm boundaries require a fresh grant and validated crossings.
        if self.cursor.primary_shadow.is_some() {
            return Err(Fault::Unsupported.into());
        }
        self.check_payer(out.budget())?;
        out.begin("heap")?;
        out.named_u32("slot_capacity", encode(self.slots.capacity())?)?;
        out.named_u32("utf16_capacity", encode(self.units.capacity())?)?;
        out.named_u32("slot_count", encode(self.cursor.slots)?)?;
        out.named_u32("utf16_count", encode(self.cursor.units)?)?;
        for &unit in self.units()? {
            out.named_u16("utf16_unit", unit)?;
        }
        let mut last_end = 0;
        let mut prefix = None;
        let slots = self.slots()?;
        for (index, slot) in slots.iter().enumerate() {
            slot.check_index(encode(index)?, self.cursor_owner)?;
            slot.check_root_link(slots)?;
            let record = match slot.0 {
                Entry::Empty
                | Entry::Pending(..)
                | Entry::Ranked(_)
                | Entry::Indexed { .. }
                | Entry::NamespaceOwner { .. }
                | Entry::Visits(_)
                | Entry::Unindexed(_) => {
                    return Err(Fault::InvalidState.into());
                }
                Entry::ClassField(link) => Record::ClassField(link.field),
                Entry::FinalizationCell { link, cell, .. } => {
                    Record::FinalizationCell(link.owner(), cell)
                }
                Entry::ForIn(state, ..) => Record::ForIn(state.object),
                Entry::Argument { item, .. } => Record::Argument(item),
                Entry::ForInKey(key, ..) => {
                    let state = self.for_in(key.owner())?;
                    Record::ForInKey {
                        owner: key.owner().0,
                        name: key.name,
                        role: state.role(ForInKeyId(encode(index)?), &key),
                    }
                }
                Entry::Private(link, _) => Record::Private {
                    owner: link.owner,
                    name: link.name,
                    member: link.member,
                },
                Entry::Export(_, cell) => {
                    let cell = cell.at(encode(index)?)?;
                    Record::Export {
                        owner: cell.owner.get(),
                        value: cell.value,
                    }
                }
                Entry::Namespace(_, row) => Record::Namespace {
                    owner: row.owner,
                    name: row.name,
                    target: row.target,
                },
                Entry::Parameter(cell) => {
                    let id = encode(index)?;
                    let cell = *cell.read(id)?;
                    let Some(HeapSlot(Entry::Property(p))) = slots.get(offset(cell.property)?)
                    else {
                        return Err(Fault::InvalidState.into());
                    };
                    Record::Parameter {
                        cell,
                        attached: p.parameter().is_some_and(|link| link.index() == id),
                    }
                }
                Entry::Template { site, value, .. } => Record::Template {
                    program: site.program,
                    target: site.target,
                    cooked: value,
                },
                Entry::VacantRoot(vacancy) => {
                    vacancy.check(self.cursor_owner, encode(index)?)?;
                    Record::Root(None)
                }
                Entry::Root(root) => Record::Root(Some(root)),
                Entry::Realm(link) => Record::Realm(
                    link.resolve(self.cursor_owner, self.cursor.last_global, encode(index)?)?
                        .1,
                ),
                Entry::CompactRoots([root, ..]) => Record::CompactRoot(root),
                Entry::BoundReceiver {
                    receiver: value, ..
                }
                | Entry::BoundArgument(_, value) => Record::BoundArgument(value),
                Entry::RegExpHead(_, head) => Record::RegExpHead(head),
                Entry::RegExpTail(_, tail) => Record::RegExpTail(tail),
                Entry::DurationTail(_, fields) => Record::DurationTail(fields),
                Entry::JointItem(item, ..) => Record::JointItem(item),
                Entry::String { start, end, .. } => {
                    let record = if start == last_end {
                        Record::String { end }
                    } else if end <= last_end {
                        Record::StringView { start, end }
                    } else if prefix == Some((start, last_end)) {
                        Record::StringAppend { end }
                    } else {
                        Record::StringSpan { start, end }
                    };
                    prefix = Some((start, end));
                    last_end = last_end.max(end);
                    record
                }
                Entry::Symbol(_, id) => Record::Symbol(id),
                Entry::WellKnown { description, .. } => Record::Symbol(Some(description)),
                Entry::RegisteredSymbol(_, name, ..) => Record::RegisteredSymbol(name),
                Entry::Resource { link, action, .. } => Record::Resource {
                    root: link.owner(),
                    action,
                },
                Entry::Object(obj) => Record::Object {
                    realm: obj.realm,
                    kind: obj.kind,
                    prototype: obj.prototype.parent(),
                    extensible: obj.prototype.extensible(),
                },
                Entry::Property(p) => Record::Property {
                    owner: p.owner,
                    key: p.key,
                    descriptor: p.descriptor(slots, encode(index)?, self.cursor_owner)?,
                },
            };
            out.begin("slot")?;
            record.write(out)?;
            out.end()?;
        }
        out.end()
    }

    /// A standalone heap cannot contain references to other stores.
    pub fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> impl Future<Output = Result<OwnedHeap<H>, SnapshotError<H::Error, R::Error>>>
    where
        R: Reader,
    {
        Self::stage(
            host,
            budget,
            input,
            None::<fn(ObjectKind) -> Result<bool, Fault<H::Error>>>,
        )
    }

    /// Check heap references and stage provisional records. The caller must
    /// validate every accepted external reference and link its store before
    /// publishing the realm. Discard this heap when any later section fails.
    pub fn stage_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        external: impl Fn(ObjectKind) -> Result<bool, Fault<H::Error>>,
    ) -> impl Future<Output = Result<OwnedHeap<H>, SnapshotError<H::Error, R::Error>>>
    where
        R: Reader,
    {
        Self::stage(host, budget, input, Some(external))
    }

    async fn stage<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        external: Option<impl Fn(ObjectKind) -> Result<bool, Fault<H::Error>>>,
    ) -> Result<OwnedHeap<H>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("heap")?;
        let HeapHeader {
            slots,
            units,
            slot_count,
            unit_count,
        } = HeapHeader::read(budget, input)?;
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        let mut heap = OwnedHeap::new();
        if slots != 0 || units != 0 {
            heap.funding = Some(Self::new_payer(&mut memory)?);
        }
        if slots != 0 {
            let buffer =
                pin!(memory.extend_storage(host, slots, || host.heap_slots(slots))).await?;
            heap.slots = Bound::bind(host, &mut memory, buffer, slots)?;
        }
        if units != 0 {
            let buffer =
                pin!(memory.extend_storage(host, units, || host.string_units(units))).await?;
            heap.units = Bound::bind(host, &mut memory, buffer, units)?;
            heap.read_units(input, unit_count)?;
        }
        let collisions = heap
            .read_slots(
                host,
                &mut memory,
                input,
                slot_count,
                unit_count,
                external.as_ref(),
            )
            .map_err(|error| {
                if matches!(error, SnapshotError::Fault(Fault::InvalidState)) {
                    SnapshotError::Invalid
                } else {
                    error
                }
            })?;
        if let Some(strings) = collisions {
            pin!(heap.check_spellings(host, &mut memory, input, strings)).await?;
        }
        input.migrate_locale_mode()?;
        input.end()?;
        memory.check(host)?;
        memory.keep();
        Ok(heap)
    }

    fn read_units<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        count: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let units = self
            .units
            .write()?
            .get_mut(..count)
            .ok_or(Fault::Capacity)?;
        for unit in units {
            *unit = input.named_u16("utf16_unit")?;
        }
        Ok(())
    }

    fn read_slots<R>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        slot_count: usize,
        unit_count: usize,
        validate: Option<&impl Fn(ObjectKind) -> Result<bool, Fault<H::Error>>>,
    ) -> Result<Option<usize>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let linked = validate.is_some();
        let external = |kind| match validate {
            Some(check) => SnapshotError::require_link(check(kind)),
            None => Err(SnapshotError::Invalid),
        };
        let mut first_view = None;
        let mut previous_string = None;
        let mut parameter_group = None;
        let mut field_root = None;
        let mut for_in_keys = Claims::default();
        let mut private_names = Claims::default();
        let mut templates = Claims::default();
        let mut registrations = Claims::default();
        let mut namespaces = NamespaceOwners::default();
        jillclimb_heap_sequence::read(input, slot_count, |input, record, slot, capture| {
            let entry = match record {
                Record::Export { owner, value } => {
                    if namespaces.last.is_none() {
                        return Err(SnapshotError::Invalid);
                    }
                    Entry::Export(
                        self.parked_place()?,
                        ExportCell::new(slot, owner, value).ok_or(SnapshotError::Invalid)?,
                    )
                }
                Record::Namespace {
                    owner,
                    name,
                    target,
                } => self.read_namespace(input, owner, name, target)?,
                Record::Argument(item) => {
                    input.check()?;
                    if let Some((_, value)) = item {
                        check_bigint(value, &external)?;
                    }
                    // Both the predecessor and captured heap handles must
                    // predate this entry. Derive the count from that prefix.
                    self.argument_entry(item)?
                }
                Record::FinalizationCell(owner, cell) => self.read_cell(owner, cell, &external)?,
                Record::JointItem(item) => {
                    check_bigint(item.padding, &external)?;
                    let owner = capture.ok_or(SnapshotError::Invalid)?;
                    input.check()?;
                    self.prepare_joint_item(owner, item)?
                }
                Record::BoundArgument(value) => {
                    let owner = capture.ok_or(SnapshotError::Invalid)?;
                    if matches!(value, Value::Object(id) if id.index() >= owner.index()) {
                        return Err(SnapshotError::Invalid);
                    }
                    check_bigint(value, &external)?;
                    // Captured handles are immutable and predate the binding.
                    self.check_value(value)?;
                    // Every target predates its wrapper. Rebuild the index
                    // from the checked prefix, never from an encoded ID.
                    if owner.index().checked_add(1) == Some(slot) {
                        let ObjectKind::BoundFunction { target, .. } = self.kind(owner)? else {
                            return Err(SnapshotError::Invalid);
                        };
                        Entry::BoundReceiver {
                            place: self.parked_place()?,
                            receiver: value,
                            base: self.constructor_target(target)?,
                        }
                    } else {
                        Entry::BoundArgument(self.parked_place()?, value)
                    }
                }
                Record::ClassField(field) => {
                    let mut link = self.prepare_field(field)?;
                    link.ordinal =
                        self.restored_ordinal(input, &mut field_root, field.class, slot)?;
                    self.cursor.last_field = Some(slot);
                    Entry::ClassField(link)
                }
                Record::Private {
                    owner,
                    name,
                    member,
                } => {
                    if !linked {
                        return Err(SnapshotError::Invalid);
                    }
                    self.read_private(input, &mut private_names, owner, name, member)?
                }
                Record::ForIn(object) => Entry::ForIn(
                    ForIn::new(object),
                    None,
                    ParkedToken::new(self.parked_place()?),
                ),
                Record::ForInKey { owner, name, role } => {
                    self.read_for_in_key(input, &mut for_in_keys, ForInId(owner), name, role)?
                }
                Record::Parameter { cell, attached } => {
                    if !linked {
                        return Err(SnapshotError::Invalid);
                    }
                    self.read_parameter(cell, attached, &mut parameter_group)?
                }
                Record::Root(None) => {
                    Entry::VacantRoot(RootVacancy::new(self.identify_cursors()?, slot))
                }
                Record::Root(Some(id)) => Entry::Root(id),
                Record::CompactRoot(id) => Entry::CompactRoots([id, None, None, None]),
                Record::Realm(scope) => {
                    if !linked
                        || self
                            .cursor
                            .last_global
                            .is_some_and(|(_, prior)| prior >= scope)
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    let start = slot.checked_add(1).ok_or(Fault::Overflow)?;
                    self.cursor.last_global = Some((RealmId::new(start), scope));
                    Entry::Realm(GlobalLink::committed(
                        self.identify_cursors()?,
                        RealmId::new(start),
                        scope,
                    ))
                }
                Record::RegExpHead(head) => Entry::RegExpHead(self.capture_slot()?, head),
                Record::RegExpTail(tail) => Entry::RegExpTail(self.capture_slot()?, tail),
                Record::DurationTail(fields) => Entry::DurationTail(self.capture_slot()?, fields),
                Record::String { end } | Record::StringAppend { end } => {
                    let append = if matches!(record, Record::StringAppend { .. }) {
                        Some(previous_string.ok_or(SnapshotError::Invalid)?)
                    } else {
                        None
                    };
                    previous_string = Some(slot);
                    self.read_string(input, slot, end, unit_count, append, first_view.is_some())?
                }
                Record::StringView { start, end } => {
                    if offset(end)? > self.cursor.units || end.saturating_sub(start) <= 1 {
                        return Err(SnapshotError::Invalid);
                    }
                    // Later appends may inherit this view’s digest. Compute
                    // all those ranges together once the slots are known.
                    first_view.get_or_insert((slot, self.cursor.units));
                    previous_string = Some(slot);
                    Entry::Unindexed(PendingString::new(slot, start, end))
                }
                Record::StringSpan { start, end } => {
                    let frontier = offset(end)?;
                    if frontier <= self.cursor.units
                        || frontier > unit_count
                        || end.saturating_sub(start) <= 1
                        || offset(start)? == self.cursor.units
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    if let Some(id) = previous_string
                        && let Entry::Unindexed(prefix) = self.slot(id)?
                        && prefix.start == start
                        && offset(prefix.end)? == self.cursor.units
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    first_view.get_or_insert((slot, self.cursor.units));
                    self.cursor.units = frontier;
                    previous_string = Some(slot);
                    Entry::Unindexed(PendingString::new(slot, start, end))
                }
                Record::Template {
                    program,
                    target,
                    cooked,
                } => {
                    let site = TemplateSite { program, target };
                    // Every pair is created by its own batch before registration.
                    if !linked
                        || cooked.index() >= slot
                        || self
                            .cursor
                            .last_template
                            .is_some_and(|prev| prev >= cooked.index())
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    let realm = self.realm_of(cooked)?.index();
                    let proof = templates.insert(self, input, [target, program, realm], None)?;
                    let previous = self.cursor.last_template.replace(slot);
                    Entry::Template {
                        slot: self.capture_slot()?,
                        site,
                        value: cooked,
                        previous,
                        proof,
                    }
                }
                Record::Symbol(id) => {
                    if let Some(id) = id {
                        self.string(id)?;
                    }
                    Entry::Symbol(SymbolId::new(slot), id)
                }
                Record::RegisteredSymbol(id) => {
                    self.string(id)?;
                    let proof = registrations.insert(self, input, [id.index(), 0, 0], None)?;
                    Entry::RegisteredSymbol(
                        SymbolId::new(slot),
                        id,
                        self.cursor.last_registration,
                        proof,
                    )
                }
                Record::Resource { root, action } => {
                    if let Action::Call(Method::Adopt { value, .. }) = action {
                        // The append-only prefix contains every realm that
                        // could register the closure. Neither the stack nor
                        // the callback identifies the borrowed adopt method.
                        if input.legacy_realms() && self.has_secondary() {
                            return Err(SnapshotRecordError::MissingRegistrationRealm.into());
                        }
                        check_bigint(value, &external)?;
                    }
                    let list = self.disposable_list(root)?;
                    if list.mode() == Mode::Sync && !matches!(action, Action::Call(_)) {
                        return Err(SnapshotError::Invalid);
                    }
                    let link = self.resource_link(list, action)?;
                    let object = self.object_mut(root)?;
                    if object.kind != ObjectKind::DisposableStack(Stack::Original(list.list))
                        || object.cell_head()? != link.previous()
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    object.prepend_cell(link.slot().get())?;
                    self.cursor.owns_tail = true;
                    Entry::Resource {
                        link,
                        arena: list.arena,
                        action,
                    }
                }
                Record::Object {
                    realm,
                    kind,
                    prototype,
                    extensible,
                } => {
                    // An owner must already exist. Guest values may refer forward.
                    self.global_scope(realm).map_err(SnapshotError::link)?;
                    if let ObjectKind::Builtin(builtin) = kind {
                        self.restore_intrinsic(realm, builtin, slot)?;
                    }
                    let mut kind = kind;
                    self.place_function(&mut kind)?;
                    let object = Object {
                        realm,
                        kind,
                        prototype: Prototype::new(prototype, extensible),
                        state: if matches!(kind, ObjectKind::SegmentIterator { .. }) {
                            ObjectState::SegmentLink(u32::MAX)
                        } else if let ObjectKind::JointIterator(JointIterator {
                            kind: JointKind::Zip(_) | JointKind::Keyed(_),
                            count,
                            ..
                        }) = kind
                        {
                            ObjectState::UncheckedZip(NonZeroU32::new(count))
                        } else {
                            ObjectState::Unchecked(None)
                        },
                        id: ObjectId::new(slot),
                        last: None,
                        private: None,
                    };
                    namespaces.note(&object, &external)?;
                    Entry::Object(object)
                }
                Record::Property {
                    owner,
                    key,
                    descriptor,
                } => {
                    // Private functions have length and name records too.
                    // Their descriptors undergo the same guest edge checks.
                    let object = self.raw_object(owner)?;
                    let links =
                        self.check_property(input, owner, object, key, descriptor.is_some())?;
                    let previous = self.object_mut(owner)?.replace_last(slot)?;
                    Entry::Property(Property {
                        place: PropertyPlace::published(slot, previous)?,
                        run_peer: slot,
                        owner,
                        key,
                        stored: descriptor.map(Stored::Own),
                        links,
                    })
                }
            };
            self.push_restored(host, budget, slot, entry)
        })?;
        if self.cursor.units != unit_count {
            return Err(SnapshotError::Invalid);
        }
        if namespaces.reordered {
            self.check_namespace_owners(input)?;
        }
        let collisions = self.index_ranges(input, first_view)?;
        self.check_slots(input, &external)?;
        self.check_prototypes(input)?;
        Ok(collisions)
    }

    /// The original methods are immutable, unlike the guest's properties.
    /// Recover exactly one of each in the owning realm, before checking roots.
    fn restore_intrinsic(
        &mut self,
        realm: RealmId,
        builtin: Builtin,
        slot: u32,
    ) -> Result<(), Fault<H::Error>> {
        let Some(name) = builtin.original() else {
            return Ok(());
        };
        let Some(index) = name.index().checked_sub(Intrinsic::ReflectApply.index()) else {
            return Ok(());
        };
        let tail = root_index(realm, Intrinsic::LegacyArguments)?;
        if tail < self.cursor.slots
            && let Entry::CompactRoots([_, extra @ ..]) = self.slot_mut(tail)?
        {
            let root = extra.get_mut(index).ok_or(Fault::InvalidState)?;
            if root.replace(slot).is_some() {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }

    /// Before relinking ready jobs, compute the callback realm of each
    /// bound function and proxy once. Both have strictly older targets,
    /// so a single forward pass covers even shared suffixes. A revoked
    /// proxy erases its target, not the realm saved in an existing job.
    pub fn index_job_realms<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<JobRealms<'_, H>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        for slot in 0..self.slot_count()? {
            input.check()?;
            let kind = self.object_at(slot)?;
            let target = if let Some(ObjectKind::BoundFunction { target, .. }) = kind {
                Some(target)
            } else if let Some(ObjectKind::Proxy { slots, .. }) = kind {
                slots.map(|link| link.target)
            } else {
                continue;
            };
            let realm = if let Some(target) = target {
                if target.index() >= slot {
                    return Err(SnapshotError::Invalid);
                }
                self.indexed_job_realm(target)?
            } else {
                None
            };
            let object = self.object_mut(ObjectId::new(slot))?;
            object.state = realm.map_or(ObjectState::Revoked, ObjectState::Callback);
        }
        Ok(JobRealms(self))
    }

    fn indexed_job_realm(&self, target: ObjectId) -> Result<Option<RealmId>, Fault<H::Error>> {
        let object = self.object(target)?;
        if !matches!(
            object.kind,
            ObjectKind::Proxy { .. } | ObjectKind::BoundFunction { .. }
        ) {
            return Ok(Some(object.realm));
        }
        match object.state {
            ObjectState::Revoked => Ok(None),
            ObjectState::Callback(realm) => Ok(Some(realm)),
            ObjectState::Granted(_)
            | ObjectState::Resolved(_)
            | ObjectState::Withdrawn
            | ObjectState::Checked(_)
            | ObjectState::Zip(_)
            | ObjectState::VisitingZip(_)
            | ObjectState::UncheckedZip(_)
            | ObjectState::SegmentLink(_)
            | ObjectState::Visiting(_)
            | ObjectState::Unchecked(_) => Err(Fault::InvalidState),
        }
    }

    /// Each object has at most one prototype. Walk each new path twice:
    /// first to detect cycles, then to mark the entire path as checked.
    /// The unpublished heap doubles as scratch and is discarded on error.
    fn check_prototypes<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let slots = self
            .slots
            .write()?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        for root in 0..slots.len() {
            input.check()?;
            let mut current = root;
            while let Some(HeapSlot(Entry::Object(object))) = slots.get_mut(current) {
                if offset(object.id.index())? != current {
                    return Err(SnapshotError::Invalid);
                }
                match object.state {
                    ObjectState::Checked(_) | ObjectState::Zip(_) => break,
                    ObjectState::UncheckedZip(live) => {
                        object.state = ObjectState::VisitingZip(live)
                    }
                    ObjectState::VisitingZip(_)
                    | ObjectState::Visiting(_)
                    | ObjectState::Granted(_)
                    | ObjectState::Resolved(_)
                    | ObjectState::Withdrawn
                    | ObjectState::SegmentLink(_)
                    | ObjectState::Callback(_)
                    | ObjectState::Revoked => {
                        return Err(SnapshotError::Invalid);
                    }
                    ObjectState::Unchecked(head) => object.state = ObjectState::Visiting(head),
                }
                input.check()?;
                let Some(parent) = object.prototype.parent() else {
                    break;
                };
                current = offset(parent.index())?;
            }
            current = root;
            while let Some(HeapSlot(Entry::Object(object))) = slots.get_mut(current) {
                let next = match object.state {
                    ObjectState::Visiting(head) => ObjectState::Checked(head),
                    ObjectState::VisitingZip(live) => ObjectState::Zip(live),
                    ObjectState::Granted(_)
                    | ObjectState::Resolved(_)
                    | ObjectState::Withdrawn
                    | ObjectState::SegmentLink(_)
                    | ObjectState::UncheckedZip(_)
                    | ObjectState::Zip(_)
                    | ObjectState::Callback(_)
                    | ObjectState::Unchecked(_)
                    | ObjectState::Checked(_)
                    | ObjectState::Revoked => break,
                };
                input.check()?;
                object.state = next;
                let Some(parent) = object.prototype.parent() else {
                    break;
                };
                current = offset(parent.index())?;
            }
        }
        Ok(())
    }

    fn push_restored<C>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        slot: u32,
        entry: Entry,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        if let Entry::Object(Object {
            kind:
                ObjectKind::Await {
                    handler:
                        AwaitHandler::Fulfill {
                            output: Some(callbacks),
                            ..
                        },
                    ..
                },
            ..
        }) = entry
        {
            // Only earlier slots are visible. Job restore reopens the
            // result after checking every possible request owner.
            self.identify_cursors()?;
            self.reserve_result(callbacks)
                .map_err(SnapshotError::link)?;
        }
        if let Entry::Object(Object {
            kind: ObjectKind::DisposableStack(Stack::Original(_)),
            ..
        }) = entry
        {
            self.identify_cursors()?;
        }
        if let Entry::Object(Object {
            kind: ObjectKind::DisposableStack(Stack::Moved(root)),
            ..
        }) = entry
        {
            let list = self
                .disposable_list(root)?
                .list
                .transferred(ObjectId::new(slot));
            self.object_mut(root)?.kind = ObjectKind::DisposableStack(Stack::Original(list));
        }
        if let Entry::Object(Object {
            kind: ObjectKind::Collection(_),
            ..
        }) = entry
        {
            self.cursor.collections = CollectionOwners::Restored;
        }
        if let Entry::Object(Object {
            kind: ObjectKind::ArrayBuffer(id),
            ..
        }) = entry
        {
            let BufferOwners::Unlinked(count) = &mut self.cursor.buffers else {
                return Err(SnapshotError::Invalid);
            };
            if id.index() != *count {
                return Err(SnapshotError::Invalid);
            }
            *count = count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        self.push(host, budget, entry)?;
        Ok(())
    }

    /// The order of insertion determines future lookup costs. Do not
    /// publish the rebuilt index until all spellings are known to be unique.
    fn index_ranges<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        first_view: Option<(u32, usize)>,
    ) -> Result<Option<usize>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if let Some((first, covered)) = first_view {
            let slots = self
                .slots
                .write()?
                .get_mut(offset(first)?..self.cursor.slots)
                .ok_or(Fault::Capacity)?;
            let units = self
                .units
                .read()?
                .get(..self.cursor.units)
                .ok_or(Fault::Capacity)?;
            PendingString::hash_boundaries(slots, units, input, Some(covered))?;
            PendingString::hash_boundaries(slots, units, input, None)?;
        }
        let mut watermark = 0;
        let mut verification = jillclimb_string_index::Verification::new(self.cursor.units);
        let mut count = 0usize;
        let mut roots = StringRoots::EMPTY;
        for at in 0..self.slot_count()? {
            input.check()?;
            let Entry::Unindexed(PendingString {
                start, end, hash, ..
            }) = self.slot(at)?
            else {
                continue;
            };
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
            let strings = self.strings()?;
            let text = strings
                .units
                .get(offset(start)?..offset(end)?)
                .ok_or(SnapshotError::Invalid)?;
            let growth = offset(end.saturating_sub(watermark))?;
            let Some(vacancy) = hash.rebuild(
                text,
                roots,
                |id| strings.indexed(id),
                growth,
                &mut verification,
                || input.check(),
            )?
            else {
                return Err(SnapshotError::Invalid);
            };
            watermark = watermark.max(end);
            let (index, root) = roots
                .bind(StringId::new(at), vacancy, growth, text.len())
                .ok_or(Fault::Overflow)?;
            HeapSlot::link_string(self.slots.write()?, &index, StringId::new(at))?;
            *self.slot_mut(offset(at)?)? = Entry::String {
                slot: root.id().index(),
                start,
                end,
                index,
                validated: Validation::default(),
            };
            self.cursor.last_string = Some(root);
        }
        self.cursor.roots = roots;
        Ok(verification.needs_ranks().then_some(count))
    }

    /// Only pathological collision chains need this scratch. Sorting by
    /// length lets us discard each rank level before constructing the next.
    async fn check_spellings<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        count: usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let size = count.checked_mul(6).ok_or(Fault::Overflow)?;
        let (mut buffer, mut memory) =
            pin!(budget.storage(host, size, || host.string_units(size))).await?;
        let (words, []) = buffer.as_mut().as_chunks_mut::<2>() else {
            return Err(Fault::Capacity.into());
        };
        let (keys, []) = words.as_chunks_mut::<3>() else {
            return Err(Fault::Capacity.into());
        };
        let mut cursor = keys.iter_mut();
        for slot in self.slots()? {
            input.check()?;
            if let Entry::String {
                start, end, index, ..
            } = slot.0
            {
                let len = end.checked_sub(start).ok_or(SnapshotError::Invalid)?;
                *cursor.next().ok_or(Fault::Capacity)? =
                    [len, index.fingerprint(), start].map(rank_word);
            }
        }
        if cursor.next().is_some() {
            return Err(Fault::Capacity.into());
        }
        let sort = |rows: &mut [[[u16; 2]; 3]], input: &mut Decoder<'_, H, R>| {
            jillclimb_index_sort::sort(
                rows,
                |key| Some(key),
                |a, b| {
                    input.check()?;
                    Ok::<_, SnapshotError<H::Error, R::Error>>(a.cmp(&b))
                },
            )
        };
        sort(keys, input)?;
        // Most strings are unrelated to the collision. Keep only possible
        // duplicates and rank the physical span containing those ranges.
        let mut first = u32::MAX;
        let mut last = 0;
        let mut kept = 0usize;
        let mut previous = None;
        for at in 0..keys.len() {
            input.check()?;
            let [len, hash, start] = *keys.get(at).ok_or(Fault::Capacity)?;
            let adjacent = previous.replace((len, hash)) == Some((len, hash))
                || keys
                    .get(at.checked_add(1).ok_or(Fault::Overflow)?)
                    .is_some_and(|[n, h, _]| (*n, *h) == (len, hash));
            if !adjacent {
                continue;
            }
            // Any two empty strings are identical.
            if rank_value(len) == 0 {
                return Err(SnapshotError::Invalid);
            }
            let end = rank_value(start)
                .checked_add(rank_value(len))
                .ok_or(Fault::Overflow)?;
            first = first.min(rank_value(start));
            last = last.max(end);
            *keys.get_mut(kept).ok_or(Fault::Capacity)? = [len, start, rank_word(end)];
            kept = kept.checked_add(1).ok_or(Fault::Overflow)?;
        }
        // Rebuild asks for ranks only for an equal-length, equal-hash pair.
        let keys = keys.get_mut(..kept).ok_or(Fault::Capacity)?;
        let units = self
            .units()?
            .get(offset(first)?..offset(last)?)
            .ok_or(Fault::Capacity)?;
        let size = units.len().checked_mul(6).ok_or(Fault::Overflow)?;
        let mut scratch =
            pin!(memory.extend_storage(host, size, || host.string_units(size))).await?;
        let mut ranks = Ranks::new(units, scratch.as_mut(), || input.check())?;
        for [_, start, end] in &mut *keys {
            input.check()?;
            let pair = ranks.pair(
                rank_value(*start)
                    .checked_sub(first)
                    .ok_or(Fault::InvalidState)?,
                rank_value(*end)
                    .checked_sub(first)
                    .ok_or(Fault::InvalidState)?,
                || input.check(),
            )?;
            [*start, *end] = pair.map(rank_word);
        }
        sort(keys, input)?;
        for [left, right] in keys.array_windows() {
            input.check()?;
            if left == right {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }

    fn read_string<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        slot: u32,
        end: u32,
        unit_count: usize,
        append: Option<u32>,
        deferred: bool,
    ) -> Result<Entry, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let boundary = self.cursor.units;
        let limit = offset(end)?;
        if limit > unit_count || limit < boundary {
            return Err(SnapshotError::Invalid);
        }
        let (start, mut hash) = if let Some(previous) = append {
            let Entry::Unindexed(prefix) = self.slot(previous)? else {
                return Err(SnapshotError::Invalid);
            };
            if offset(prefix.end)? != boundary || prefix.start == prefix.end || limit == boundary {
                return Err(SnapshotError::Invalid);
            }
            (prefix.start, prefix.hash)
        } else {
            // Single units have permanent IDs outside the heap.
            if limit.checked_sub(boundary) == Some(1) {
                return Err(SnapshotError::Invalid);
            }
            (encode(boundary)?, Digest::EMPTY)
        };
        if !deferred {
            let storage: &[u16] = self.units.read()?;
            let text = storage.get(boundary..limit).ok_or(SnapshotError::Invalid)?;
            for chunk in text.chunks(256) {
                input.check()?;
                hash.extend(chunk);
            }
        }
        self.cursor.units = limit;
        Ok(Entry::Unindexed(PendingString {
            hash,
            ..PendingString::new(slot, start, end)
        }))
    }

    /// Values and mutable prototypes can point forward. Resolve them after
    /// constructing the complete table of stable, typed identities.
    fn check_slots<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        external: &impl Fn(ObjectKind) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut installed_end = 0;
        let mut segment_iterators = false;
        let mut realm = RealmId::PRIMARY;
        for index in 0..self.cursor.slots {
            input.check()?;
            match self.slot(encode(index)?)? {
                Entry::Realm(link) => {
                    let (next, _) =
                        link.resolve(self.cursor_owner, self.cursor.last_global, encode(index)?)?;
                    // Validate each additional realm only after reconstructing
                    // its object links. The primary table may be incomplete.
                    if realm != RealmId::PRIMARY {
                        self.check_intrinsics(&mut input.traversal(), realm)?;
                    }
                    realm = next;
                }
                Entry::CompactRoots([legacy, apply, as_int_n, max]) => {
                    if let Some(id) = legacy {
                        self.check_root(realm, index, id)?;
                    }
                    for (name, id) in [
                        (Intrinsic::ReflectApply, apply),
                        (Intrinsic::BigIntAsIntN, as_int_n),
                        (Intrinsic::MathMax, max),
                    ] {
                        if let Some(id) = id {
                            self.object_mut(ObjectId::new(id))?
                                .claim_original(realm, name)
                                .ok_or(SnapshotError::Invalid)?;
                        }
                    }
                }
                Entry::Root(id) => self.check_root(realm, index, id)?,
                Entry::Export(_, cell) => {
                    if let Some(value) = cell.at(encode(index)?)?.value {
                        check_bigint(value, external)?;
                        self.check_value(value)?;
                    }
                }
                Entry::RegExpHead(..) => {
                    let owner = index.checked_sub(1).ok_or(SnapshotError::Invalid)?;
                    let ctor = ObjectId::new(encode(owner)?);
                    let realm = self.realm_of(ctor)?;
                    if self.intrinsic_in(realm, Intrinsic::RegExp)? != ctor {
                        return Err(SnapshotError::Invalid);
                    }
                    input.check()?;
                    if !self
                        .history_of(realm, ctor)?
                        .valid(|id| self.string(id).map(<[u16]>::len))?
                    {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::RegExpTail(..) => {
                    let before = index.checked_sub(1).ok_or(SnapshotError::Invalid)?;
                    if !matches!(self.slot(encode(before)?)?, Entry::RegExpHead(..)) {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::Object(object) => {
                    segment_iterators |= matches!(object.kind, ObjectKind::SegmentIterator { .. });
                    self.check_object(input, encode(index)?, object, external)?
                }
                Entry::Property(Property {
                    stored: Some(Stored::Own(d)),
                    ..
                }) => {
                    if let Kind::Data { value, .. } = d.kind {
                        check_bigint(value, external)?;
                    }
                    self.check_descriptor(d)?;
                }
                Entry::ForIn(state, ..) => {
                    if let Some(id) = state.object {
                        self.object(id)?;
                    }
                    if state.pending.is_some() && !state.visited_after_pending() {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::ForInKey(key, ..) => {
                    let state = self.for_in(key.owner())?;
                    if state.object.is_some() && state.visited.is_none() {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::Private(link, _) => match link.member {
                    Member::Own(PrivateElement::Field(value)) => {
                        check_bigint(value, external)?;
                        self.check_value(value)?;
                    }
                    Member::Own(PrivateElement::Functions(element))
                    | Member::Definition(element) => {
                        let purpose = if matches!(link.member, Member::Own(_)) {
                            ClassMember::StaticMethod
                        } else {
                            ClassMember::InstanceMethod
                        };
                        self.check_method(encode(index)?, link.owner, element, purpose)?;
                    }
                    Member::Instance(origin) => {
                        if index >= installed_end {
                            installed_end =
                                self.check_brand_group(input, index, link.owner, origin)?;
                        }
                    }
                },
                Entry::Parameter(cell) => {
                    let cell = cell.read(encode(index)?)?;
                    check_bigint(cell.value, external)?;
                    self.check_value(cell.value)?;
                }
                Entry::Empty
                | Entry::Pending(..)
                | Entry::Ranked(_)
                | Entry::Indexed { .. }
                | Entry::NamespaceOwner { .. }
                | Entry::Visits(_)
                | Entry::Unindexed(_) => {
                    return Err(SnapshotError::Invalid);
                }
                Entry::VacantRoot(_)
                | Entry::Namespace(..)
                | Entry::ClassField(_)
                | Entry::Argument { .. }
                | Entry::DurationTail(..)
                | Entry::FinalizationCell { .. }
                | Entry::BoundReceiver { .. }
                | Entry::BoundArgument(..)
                | Entry::Template { .. }
                | Entry::JointItem(..)
                | Entry::String { .. }
                | Entry::Symbol(..)
                | Entry::WellKnown { .. }
                | Entry::RegisteredSymbol(..)
                | Entry::Resource { .. }
                | Entry::Property(_) => {}
            }
        }
        if realm != RealmId::PRIMARY {
            self.check_intrinsics(&mut input.traversal(), realm)?;
        }
        if segment_iterators {
            self.check_segment_iterators(input)?;
        }
        Ok(())
    }

    /// Creation publishes each arguments object and all its cells together.
    /// Only the earlier property link can be checked here. The mutable value
    /// may name a later object, and the binding lives in a different store.
    fn read_parameter(
        &mut self,
        cell: Parameter,
        attached: bool,
        group: &mut Option<ParameterGroup>,
    ) -> Result<Entry, Fault<H::Error>> {
        let index = encode(self.cursor.slots)?;
        let Entry::Property(p) = self.slot(cell.property)? else {
            return Err(Fault::InvalidState);
        };
        if cell.scope == 0
            || p.parameter().is_some()
            || !matches!(self.kind(p.owner)?, ObjectKind::Arguments { mapped: true })
            || p.array_index(self.slots()?, self.units()?)?.is_none()
        {
            return Err(Fault::InvalidState);
        }
        if let Some(previous) = group {
            if p.owner == previous.owner {
                if cell.scope != previous.scope || index.checked_sub(1) != Some(previous.last) {
                    return Err(Fault::InvalidState);
                }
            } else if p.owner.index() <= previous.last {
                return Err(Fault::InvalidState);
            }
        }
        let id = ParameterId::new(index).ok_or(Fault::InvalidState)?;
        if attached {
            self.attach_parameter(p.owner, p.key, cell.property, id, cell.value)?;
        }
        *group = Some(ParameterGroup {
            owner: p.owner,
            scope: cell.scope,
            last: index,
        });
        self.cursor.parameters = self
            .cursor
            .parameters
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        self.cursor.last_parameter = Some(id);
        let arena = self.identify_cursors()?;
        self.cursor.owns_tail = true;
        Ok(Entry::Parameter(ParameterCell {
            alias: None,
            arena,
            id,
            record: cell,
        }))
    }

    /// A namespace has a fixed realm, prototype and extensibility. Its
    /// unpublished slot has room for the exact ownership proof alongside
    /// its variable fields. No extra storage is needed at the memory limit.
    fn check_namespace_owners<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut owners = Claims::default();
        for index in 0..self.cursor.slots {
            input.check()?;
            let Entry::Object(Object {
                kind: ObjectKind::ModuleNamespace { program },
                id,
                prototype,
                state,
                last,
                private,
                ..
            }) = self.slot(encode(index)?)?
            else {
                continue;
            };
            let proof = owners.insert_at(self, input, encode(index)?, [program, 0, 0], None)?;
            *self.slot_mut(index)? = Entry::NamespaceOwner {
                proof,
                id,
                prototype,
                state,
                last,
                private,
            };
        }
        for index in 0..self.cursor.slots {
            input.check()?;
            let entry = self.slot_mut(index)?;
            if let Entry::NamespaceOwner {
                proof:
                    Proof {
                        key: [program, _, _],
                        ..
                    },
                id,
                prototype,
                state,
                last,
                private,
            } = *entry
            {
                *entry = Entry::Object(Object {
                    realm: RealmId::PRIMARY,
                    kind: ObjectKind::ModuleNamespace { program },
                    id,
                    prototype,
                    state,
                    last,
                    private,
                });
            }
        }
        Ok(())
    }

    /// The snapshot contains resolutions only. Build the sorted list from
    /// the validated prefix so an input cannot supply links or form a cycle.
    fn read_namespace<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        name: StringId,
        target: NamespaceTarget,
    ) -> Result<Entry, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let original = self.object(owner)?;
        let exports = original.cell_head()?.map(NonZeroU32::get);
        let ObjectKind::ModuleNamespace { .. } = original.kind else {
            return Err(SnapshotError::Invalid);
        };
        self.namespace_value(target)?;
        let text = self.string(name)?;
        for scalar in char::decode_utf16(text.iter().copied()) {
            input.check()?;
            scalar.map_err(|_| SnapshotError::Invalid)?;
        }
        if let Some(head) = exports {
            let first = self.namespace_entry(owner, head)?;
            if !jillclimb_namespace::precedes(text, self.string(first.name)?, || input.check())? {
                return Err(SnapshotError::Invalid);
            }
        }
        let slot = self.capture_slot()?;
        let place = self.parked_place()?;
        let object = self.object_mut(owner)?;
        if object.kind != original.kind || object.cell_head()? != original.cell_head()? {
            return Err(SnapshotError::Invalid);
        }
        object.prepend_cell(slot.get())?;
        Ok(Entry::Namespace(
            place,
            jillclimb_namespace::Export {
                owner,
                name,
                target,
                next: exports,
            },
        ))
    }

    /// The sole ordinary property is installed with the namespace shell.
    /// Guest string keys always resolve through the immutable exports list.
    fn check_namespace_tag(&self, index: u32, object: Object) -> Result<(), Fault<H::Error>> {
        let last = object.last().ok_or(Fault::InvalidState)?;
        if index.checked_add(1) != Some(last) {
            return Err(Fault::InvalidState);
        }
        let Entry::Property(Property {
            owner,
            key: PropertyKey::Symbol(symbol),
            stored:
                Some(Stored::Own(Descriptor {
                    enumerable: false,
                    configurable: false,
                    kind:
                        Kind::Data {
                            value: Value::String(tag),
                            writable: false,
                        },
                })),
            place: PropertyPlace::Slot(_, None),
            ..
        }) = self.slot(last)?
        else {
            return Err(Fault::InvalidState);
        };
        if owner.index() != index
            || symbol != self.well_known(WellKnownSymbol::ToStringTag)?
            || tag.index() >= index
            || self.string(tag)? != jillclimb_namespace::TAG
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Registrations capture only already-created guest values. Rebuild
    /// their per-registry order while those are the only visible slots.
    fn read_cell<E>(
        &mut self,
        owner: ObjectId,
        cell: Cell,
        external: &impl Fn(ObjectKind) -> Result<(), SnapshotError<H::Error, E>>,
    ) -> Result<Entry, SnapshotError<H::Error, E>> {
        if let Some(token) = cell.token()
            && self.weak_target(token.value())?.is_none()
        {
            return Err(SnapshotError::Invalid);
        }
        if let Cell::Registered { holding, .. } = cell {
            let target = holding.target();
            let held = holding.held();
            if self.weak_target(target.value())?.is_none() {
                return Err(SnapshotError::Invalid);
            }
            check_bigint(held, external)?;
            self.check_value(held)?;
        }
        let index = encode(self.cursor.slots)?;
        let arena = self.identify_cursors()?;
        let object = self.object_mut(owner)?;
        if !matches!(object.kind, ObjectKind::FinalizationRegistry { .. }) {
            return Err(SnapshotError::Invalid);
        }
        let link = RegistrationLink::new(owner, index, object.cell_head()?)?;
        object.prepend_cell(index)?;
        self.cursor.owns_tail = true;
        Ok(Entry::FinalizationCell { arena, link, cell })
    }

    fn read_private<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        seen: &mut Claims,
        owner: ObjectId,
        name: PrivateId,
        member: Member,
    ) -> Result<Entry, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let index = NonZeroU32::new(encode(self.cursor.slots)?).ok_or(SnapshotError::Invalid)?;
        let previous = self.object(owner)?.private;
        let link = Link {
            owner,
            name,
            member,
            previous,
        };
        link.check(owner, index)?;
        let stamp = if let Member::Instance(origin) = member {
            Some(origin)
        } else {
            None
        };
        seen.insert(self, input, [name.index(), owner.index(), 0], stamp)?;
        let mut proof = PrivateProof::default();
        // The receiver captures only instance definitions. Skip intervening
        // static members once, in publication order, rather than rediscovering
        // them for every receiver during brand validation.
        if let Some(id) = previous {
            let Entry::Private(earlier, prior) = self.slot(id.get())? else {
                return Err(SnapshotError::Invalid);
            };
            proof.previous_definition = if matches!(earlier.member, Member::Definition(_)) {
                Some(id)
            } else {
                prior.previous_definition
            };
        }
        self.object_mut(owner)?.private = Some(index);
        Ok(Entry::Private(StoredLink::new(link, index), proof))
    }

    /// The first closure precedes its definition. A complementary
    /// accessor can be attached later, but must be a distinct closure.
    fn check_method(
        &self,
        index: u32,
        class: ObjectId,
        element: PrivateFunctions,
        purpose: ClassMember,
    ) -> Result<(), Fault<H::Error>> {
        let mut earlier = false;
        element.check_functions(|id| {
            self.member_functions(class, id, purpose)?;
            earlier |= id.index() < index;
            Ok(())
        })?;
        if !earlier {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Installation appends the class's entire instance method list
    /// in one batch. Verify the same order, receiver and captures once.
    fn check_brand_group<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        start: usize,
        owner: ObjectId,
        origin: NonZeroU32,
    ) -> Result<usize, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let class = self.private_entry(origin.get())?.owner;
        let mut next = self.object(class)?.private;
        let mut end = start;
        while let Some(index) = next {
            input.check()?;
            let Entry::Private(source, proof) = self.slot(index.get())? else {
                return Err(SnapshotError::Invalid);
            };
            source.check(class, index)?;
            next = proof.previous_definition;
            if matches!(source.member, Member::Definition(_)) {
                let brand = self.private_entry(encode(end)?)?;
                if brand.owner != owner
                    || !matches!(brand.member, Member::Instance(id) if id == index)
                {
                    return Err(SnapshotError::Invalid);
                }
                source.capture(index, brand.name, encode(start)?)?;
                end = end.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        if end == start {
            return Err(SnapshotError::Invalid);
        }
        self.object_mut(class)?.prototype.flags_mut().methods_shared = true;
        Ok(end)
    }

    /// Reconstruct a forward queue and a reverse visit history in slot
    /// order. All keys of a level were captured before its first visit.
    fn read_for_in_key<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        seen: &mut Claims,
        owner: ForInId,
        name: StringId,
        role: KeyRole,
    ) -> Result<Entry, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let Entry::ForIn(mut state, mut pending_tail, token) = self.slot(owner.0)? else {
            return Err(SnapshotError::Invalid);
        };
        self.string(name)?;
        let place = self.parked_place()?;
        let id = ForInKeyId(place.index);
        let replay = state.replay(id, role).ok_or(SnapshotError::Invalid)?;
        let Replay::Insert(list, head) = replay else {
            let (key, _) = ForInKey::insert(owner, ForInList::Pending, name, None);
            return Ok(Entry::ForInKey(key, Proof::default(), place));
        };
        let visited = list == ForInList::Visited;
        // The same name can occur both in the visited set and on a
        // later prototype. Within either list it must be unique.
        let proof = seen.insert(
            self,
            input,
            [name.index(), owner.0, u32::from(visited)],
            None,
        )?;
        let adjacent = if visited {
            head
        } else {
            pending_tail.replace(id)
        };
        let (key, tail) = ForInKey::insert(owner, list, name, adjacent);
        if let Some(tail) = tail {
            let Entry::ForInKey(previous, ..) = self.slot_mut(offset(tail.0)?)? else {
                return Err(SnapshotError::Invalid);
            };
            previous.next = Some(id);
        }
        *self.slot_mut(offset(owner.0)?)? = Entry::ForIn(state, pending_tail, token);
        Ok(Entry::ForInKey(key, proof, place))
    }

    /// Check the frozen object pairs of a staged heap before publication.
    /// The caller must also match each pair to a retained template instruction.
    pub fn check_templates<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            TemplatePart<'_>,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut next = self.cursor.last_template;
        while let Some(slot) = next {
            input.check()?;
            let Entry::Template {
                site,
                value: cooked,
                previous,
                ..
            } = self.slot(slot)?
            else {
                return Err(SnapshotError::Invalid);
            };
            if cooked.index() >= slot || previous.is_some_and(|p| p >= cooked.index()) {
                return Err(SnapshotError::Invalid);
            }
            next = previous;
            let cooked_array = self.object(cooked)?;
            let ObjectKind::Array {
                length,
                writable: false,
            } = cooked_array.kind
            else {
                return Err(SnapshotError::Invalid);
            };
            let mut cooked_keys = cooked_array.last();
            let Value::Object(raw) = self.template_data(input, cooked, &mut cooked_keys, None)?
            else {
                return Err(SnapshotError::Invalid);
            };
            if raw.index() <= cooked.index() || raw.index() >= slot {
                return Err(SnapshotError::Invalid);
            }
            let raw_array = self.object(raw)?;
            let prototype = Some(self.intrinsic_in(cooked_array.realm, Intrinsic::ArrayPrototype)?);
            if length == 0
                || cooked_array.realm != raw_array.realm
                || cooked_array.kind != raw_array.kind
                || cooked_array.prototype.parent() != prototype
                || raw_array.prototype.parent() != prototype
                || cooked_array.prototype.extensible()
                || raw_array.prototype.extensible()
                || cooked_array.last().is_some_and(|p| p >= slot)
                || raw_array.last().is_some_and(|p| p >= slot)
            {
                return Err(SnapshotError::Invalid);
            }
            let mut raw_keys = raw_array.last();
            for index in ArrayIndex::below(length).rev() {
                let value = self.template_data(input, cooked, &mut cooked_keys, Some(index))?;
                let cooked = if let Value::String(id) = value {
                    Some(self.string(id)?)
                } else if matches!(value, Value::Undefined) {
                    None
                } else {
                    return Err(SnapshotError::Invalid);
                };
                let Value::String(id) =
                    self.template_data(input, raw, &mut raw_keys, Some(index))?
                else {
                    return Err(SnapshotError::Invalid);
                };
                check(
                    input,
                    TemplatePart {
                        site,
                        length,
                        index: index.get(),
                        cooked,
                        raw: self.string(id)?,
                    },
                )?;
            }
            if cooked_keys.is_some() || raw_keys.is_some() {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }

    /// Property links follow reverse insertion order. The raw link was
    /// created last, immediately after the numbered elements.
    fn template_data<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        next: &mut Option<u32>,
        index: Option<ArrayIndex>,
    ) -> Result<Value, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.check()?;
        let slot = next.ok_or(SnapshotError::Invalid)?;
        let Entry::Property(row) = self.slot(slot)? else {
            return Err(SnapshotError::Invalid);
        };
        *next = row.previous_for(owner, slot)?;
        let PropertyKey::String(key) = row.key else {
            return Err(SnapshotError::Invalid);
        };
        let units = self.string(key)?;
        let valid = if index.is_some() {
            array_index(units) == index
        } else {
            units.iter().copied().eq("raw".encode_utf16())
        };
        let Some(Stored::Own(Descriptor {
            configurable: false,
            enumerable,
            kind: Kind::Data {
                value,
                writable: false,
            },
        })) = row.stored
        else {
            return Err(SnapshotError::Invalid);
        };
        if !valid || enumerable != index.is_some() {
            return Err(SnapshotError::Invalid);
        }
        Ok(value)
    }

    /// A realm with an initialized heap must have every bootstrap root
    /// and its immutable internal brand, even when guest code has changed
    /// the root object's ordinary properties or prototype.
    pub fn check_realm<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        self.check_realm_with(&mut input.traversal())
    }

    fn check_realm_with<C>(
        &self,
        work: &mut Traversal<'_, H>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let strings = self.strings()?;
        for field in IteratorField::METHODS
            .into_iter()
            .chain(IteratorField::RESULTS)
        {
            let placement = strings
                .find_snapshot(None, field.units(), work)
                .map_err(Fault::widen)?;
            if !matches!(placement, Placement::Existing(_)) {
                return Err(SnapshotError::Invalid);
            }
        }
        for &symbol in WellKnownSymbol::ALL {
            work.check().map_err(Stop::fault)?;
            self.well_known(symbol).map_err(SnapshotError::link)?;
        }
        self.check_intrinsics(work, RealmId::PRIMARY)
    }

    fn check_intrinsics<C>(
        &self,
        work: &mut Traversal<'_, H>,
        realm: RealmId,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        for &name in Intrinsic::ALL {
            work.check().map_err(Stop::fault)?;
            let id = self
                .intrinsic_in(realm, name)
                .map_err(SnapshotError::link)?;
            let kind = self.kind(id)?;
            let valid = if name == Intrinsic::ArrayPrototype {
                matches!(kind, ObjectKind::Array { .. })
            } else if name == Intrinsic::StringPrototype {
                matches!(kind,ObjectKind::String(s) if self.string(s)?.is_empty())
            } else if name == Intrinsic::BooleanPrototype {
                matches!(kind, ObjectKind::Boolean(false))
            } else if name == Intrinsic::NumberPrototype {
                matches!(kind,ObjectKind::Number(n) if n.to_bits()==0)
            } else if name == Intrinsic::Intl {
                matches!(kind, ObjectKind::Intl { fallback } if fallback.index().checked_add(1) == Some(id.index()))
            } else if let Some(function) = name.function() {
                kind == ObjectKind::Builtin(function.builtin())
                    && (name != Intrinsic::ThrowTypeError || !self.extensible(id)?)
            } else {
                matches!(kind, ObjectKind::Ordinary)
            };
            if !valid {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }

    /// Claim each original once. A symbol loses its unclaimed kind when
    /// linked, so another root can never select it.
    fn check_root<C>(
        &mut self,
        realm: RealmId,
        index: usize,
        id: u32,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let index = index
            .checked_sub(offset(realm.index())?)
            .ok_or(SnapshotError::Invalid)?;
        let count = intrinsic_count(self.slots()?, realm)?;
        if let Some(name) = Intrinsic::ALL.get(index).filter(|_| index < count) {
            let object = self.object(ObjectId::new(id))?;
            if object.realm != realm {
                return Err(SnapshotError::Invalid);
            }
            if *name == Intrinsic::RegExp {
                if object.kind != ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor)) {
                    return Err(SnapshotError::Invalid);
                }
                self.history_of(realm, ObjectId::new(id))?;
            }
            if *name == Intrinsic::ObjectPrototype && object.prototype.parent().is_some() {
                return Err(SnapshotError::Invalid);
            }
            self.object_mut(ObjectId::new(id))?
                .claim_original(realm, *name)
                .ok_or(SnapshotError::Invalid)?;
        } else {
            let i = index.checked_sub(count).ok_or(SnapshotError::Invalid)?;
            let symbol = WellKnownSymbol::ALL.get(i).ok_or(SnapshotError::Invalid)?;
            let Entry::Symbol(_, Some(description)) = self.slot(id)? else {
                return Err(SnapshotError::Invalid);
            };
            let desc = self.string(description)?;
            if !desc.iter().copied().eq(symbol.description().encode_utf16()) {
                return Err(SnapshotError::Invalid);
            }
            let issued = self.slot_mut(offset(id)?)?;
            if !matches!(issued, Entry::Symbol(_, Some(text)) if *text == description) {
                return Err(SnapshotError::Invalid);
            }
            *issued = Entry::WellKnown {
                name: *symbol,
                id: SymbolId::new(id),
                description,
            };
        }
        Ok(())
    }

    fn check_object<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        index: u32,
        object: Object,
        external: &impl Fn(ObjectKind) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if let Some(parent) = object.prototype.parent() {
            self.object(parent)?;
        }
        match object.kind {
            // Segment boundaries are checked together after all objects.
            ObjectKind::SegmentIterator { .. }
            | ObjectKind::Ordinary
            | ObjectKind::Array { .. }
            | ObjectKind::Arguments { mapped: true }
            | ObjectKind::Error
            | ObjectKind::Builtin(_)
            | ObjectKind::HostFunction(..)
            | ObjectKind::Number(_)
            | ObjectKind::Boolean(_)
            | ObjectKind::PluralRules(_)
            | ObjectKind::Temporal(_)
            | ObjectKind::IteratorUnwrap(_)
            | ObjectKind::DurationFormat(_)
            | ObjectKind::RelativeTimeFormat(_)
            | ObjectKind::Date(_)
            | ObjectKind::DisplayNames(_)
            | ObjectKind::ListFormat(_)
            | ObjectKind::DisposableStack(_)
            | ObjectKind::ArrayIterator { array: None, .. } => {}
            ObjectKind::ArrayIterator {
                array: Some(id), ..
            } => {
                return self.check_iterator_links(index, id, None);
            }
            ObjectKind::WeakRef(target) => {
                if target.index() >= index || self.weak_target(target.value())?.is_none() {
                    return Err(SnapshotError::Invalid);
                }
            }
            ObjectKind::FinalizationRegistry { cleanup: target }
            | ObjectKind::BoundFunction { target, .. } => {
                if target.index() >= index || !self.kind(target)?.is_callable() {
                    return Err(SnapshotError::Invalid);
                }
            }
            ObjectKind::AsyncFromSync { iterator, next }
            | ObjectKind::WrappedIterator { iterator, next } => {
                return self.check_iterator_links(index, iterator, next);
            }
            ObjectKind::IteratorHelper(state) => {
                if !state.valid(
                    index,
                    |id| Ok(self.kind(id)?.is_callable()),
                    |floor, head, counts| self.check_window_block(input, floor, head, counts),
                )? {
                    return Err(SnapshotError::Invalid);
                }
            }
            ObjectKind::IteratorReject(iterator) => {
                return self.check_iterator_links(index, iterator, None);
            }
            ObjectKind::JointIterator(joint) => {
                return self.check_joint_iterator(input, index, joint);
            }
            ObjectKind::Proxy { slots, .. } => {
                // Public properties and ordinary prototype state cannot
                // belong to the proxy itself. Private elements can.
                external(object.kind)?;
                if object.prototype.parent().is_some()
                    || object.last().is_some()
                    || !object.prototype.extensible()
                {
                    return Err(SnapshotError::Invalid);
                }
                // Pre-GC images always retain both cleared objects. Compaction
                // can put survivors from unrelated pairs next to each other.
                if slots.is_some() || input.legacy_gc() {
                    return SnapshotError::require_link(
                        self.proxy_links(index, slots, object.kind.is_callable())
                            .map_err(Fault::widen),
                    );
                }
            }
            ObjectKind::ProxyRevoker(link) => {
                if link.is_some() || input.legacy_gc() {
                    return SnapshotError::require_link(
                        self.revoker_link(index, link).map_err(Fault::widen),
                    );
                }
            }
            ObjectKind::String(id) => {
                self.string(id)?;
            }
            ObjectKind::Intl { fallback } => {
                return self.check_intl_fallback(
                    &mut input.traversal(),
                    index,
                    object.realm,
                    fallback,
                );
            }
            ObjectKind::Locale(id) => return self.check_locale(input, id),
            ObjectKind::DateTimeFormat {
                locale,
                options,
                bound,
            } => {
                if !jillclimb_date_record::valid_locale(self.string(locale)?, options) {
                    return Err(SnapshotError::Invalid);
                }
                self.check_bound(index, bound)?;
            }
            ObjectKind::Collator { bound, .. } => self.check_bound(index, bound)?,
            ObjectKind::FormatFunction(formatter) => self.check_formatter(index, formatter)?,
            ObjectKind::NumberFormat {
                locale,
                options,
                bound,
            } => {
                if !jillclimb_number_record::valid_locale(self.string(locale)?, options) {
                    return Err(SnapshotError::Invalid);
                }
                self.check_bound(index, bound)?;
            }
            ObjectKind::Symbol(id) => {
                self.symbol(id)?;
            }
            ObjectKind::StringIterator { string, index } => {
                point_suffix(self.string(string)?, index).ok_or(SnapshotError::Invalid)?;
            }
            ObjectKind::Duration(_) => {
                self.duration(ObjectId::new(index))?;
            }
            ObjectKind::Arguments { mapped: false } => return self.check_unmapped(input, object),
            ObjectKind::RawJson => return self.check_raw_json(input, object),
            ObjectKind::Segmenter {
                granularity,
                locale,
            } => {
                Segmenter::from_slots(self.string(locale)?, self.string(granularity)?)
                    .ok_or(SnapshotError::Invalid)?;
            }
            ObjectKind::Segments {
                segmenter,
                input: text,
            } => {
                if !matches!(self.kind(segmenter)?, ObjectKind::Segmenter { .. }) {
                    return Err(SnapshotError::Invalid);
                }
                self.string(text)?;
            }
            ObjectKind::Function {
                home: Some(home), ..
            } => {
                external(object.kind)?;
                return self.check_home(input, index, object, home);
            }
            ObjectKind::BigInt(_)
            | ObjectKind::Function { home: None, .. }
            | ObjectKind::Promise(_)
            | ObjectKind::Collection(_)
            | ObjectKind::CollectionIterator(_)
            | ObjectKind::Generator(_)
            | ObjectKind::AsyncGenerator(_)
            | ObjectKind::Await { .. }
            | ObjectKind::PromiseFunction(_)
            | ObjectKind::ArrayBuffer(_)
            | ObjectKind::TypedArray { .. }
            | ObjectKind::DataView { .. } => {
                external(object.kind)?;
            }
            ObjectKind::RegExp { source, flags, .. } => {
                external(object.kind)?;
                self.string(source)?;
                self.string(flags)?;
                // The value and writability of lastIndex can both change.
                return self.check_permanent(input, object, &LAST_INDEX.map(u16::from), |kind| {
                    matches!(kind, Kind::Data { .. })
                });
            }
            ObjectKind::RegExpStringIterator {
                regexp,
                input: text,
                ..
            } => {
                // Both identities exist before iterator creation. A custom
                // species can return any object, and its current flags may
                // differ from the iteration modes captured by matchAll.
                if regexp.index() >= index
                    || (text.index() >= index && jillclimb_string_unit::get(text).is_none())
                {
                    return Err(SnapshotError::Invalid);
                }
                self.object(regexp)?;
                self.string(text)?;
            }
            ObjectKind::ModuleNamespace { .. } => self.check_namespace_tag(index, object)?,
            ObjectKind::HostMethod {
                binding, context, ..
            } => {
                return SnapshotError::require_link(
                    self.host_method_links(index, binding, context)
                        .map_err(Fault::widen),
                );
            }
        }
        Ok(())
    }

    /// A method must use a direct grant. Linking to another method
    /// could admit a cycle or change the meaning of its context.
    fn host_method_links(
        &self,
        index: u32,
        binding: ObjectId,
        context: ObjectId,
    ) -> Result<bool, Fault<Infallible>> {
        if binding.index() >= index || context.index() >= index {
            return Ok(false);
        }
        self.object(context)?;
        Ok(matches!(
            self.kind_compact(binding)?.host_brand(),
            Some(HostCallable::Function | HostCallable::Keyed(_))
        ))
    }

    /// The VM separately checks constructor eligibility, including indirect
    /// bound targets. Only pre-GC snapshots check for a cleared neighbor.
    fn proxy_links(
        &self,
        index: u32,
        slots: Option<ProxySlots>,
        callable: bool,
    ) -> Result<bool, Fault<Infallible>> {
        let Some(slots) = slots else {
            let next = index.checked_add(1).ok_or(Fault::InvalidState)?;
            return Ok(self.kind_compact(ObjectId::new(next))? == ObjectKind::ProxyRevoker(None));
        };
        if slots.target.index() >= index
            || slots.handler.index() >= index
            || self.kind_compact(slots.target)?.is_callable() != callable
        {
            return Ok(false);
        }
        self.object(slots.handler)?;
        Ok(true)
    }

    /// Revocation clears the link and both proxy slots together.
    fn revoker_link(&self, index: u32, link: Option<ObjectId>) -> Result<bool, Fault<Infallible>> {
        let proxy = ObjectId::new(index.checked_sub(1).ok_or(Fault::InvalidState)?);
        let ObjectKind::Proxy { slots, .. } = self.kind_compact(proxy)? else {
            return Ok(false);
        };
        Ok(link == slots.map(|_| proxy))
    }

    /// Both captured handles must name earlier objects. A non-callable
    /// cached next method is valid until the iterator is stepped.
    fn check_iterator_links<C>(
        &self,
        owner: u32,
        iterator: ObjectId,
        next: Option<ObjectId>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        for target in core::iter::once(iterator).chain(next) {
            if target.index() >= owner {
                return Err(SnapshotError::Invalid);
            }
            self.object(target)?;
        }
        Ok(())
    }

    /// List counts are rebuilt from earlier links during restore.
    /// Every link in a window block must postdate the preceding block.
    fn check_window_block<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        floor: u32,
        head: u32,
        counts: Range<u32>,
    ) -> Result<bool, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut index = head;
        while index > floor {
            input.check()?;
            let Entry::Argument { count, item, .. } = self.slot(index)? else {
                return Ok(false);
            };
            if index == head && !counts.contains(&count) {
                return Ok(false);
            }
            let Some((previous, _)) = item else {
                return Ok(count == 0);
            };
            if previous >= index {
                return Ok(false);
            }
            index = previous;
        }
        Ok(false)
    }

    fn check_joint_iterator<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        index: u32,
        joint: JointIterator,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if let JointKind::Concat(Some(active)) = joint.kind {
            // The active iterator and next method may have been
            // created lazily, after all immutable input slots.
            self.object(active.iterator)?;
            if !self.kind(active.next)?.is_callable() {
                return Err(SnapshotError::Invalid);
            }
        } else if joint.state == GeneratorState::SuspendedYield {
            input.check()?;
            if !matches!(
                self.object(ObjectId::new(index))?.state,
                ObjectState::UncheckedZip(Some(_))
            ) {
                return Err(SnapshotError::Invalid);
            }
        }

        Ok(())
    }

    /// Multiple segmenters can share the same input and settings. Check
    /// offsets in ascending order so each group replays its prefix once.
    /// Only the scratch links move, never the objects or their saved indices.
    fn check_segment_iterators<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if self.floor.is_some() {
            return Err(SnapshotError::Invalid);
        }
        let slots = self
            .slots
            .write()?
            .get_mut(..self.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let mut next = jillclimb_index_sort::linked(
            slots,
            |slot| {
                let Entry::Object(Object {
                    kind: ObjectKind::SegmentIterator { .. },
                    state: ObjectState::SegmentLink(restore_link),
                    ..
                }) = &mut slot.0
                else {
                    return None;
                };
                Some(restore_link)
            },
            |rows, at| Ok(SegmentBoundary::read(rows, at)?),
            || input.check(),
        )?;
        if next == u32::MAX {
            return Ok(());
        }
        // Hold the sorted rows and their text through replay. A fresh
        // host view must not substitute a different prefix at a saved offset.
        let units = self
            .units
            .read()?
            .get(..self.cursor.units)
            .ok_or(Fault::Capacity)?;
        let mut replay = None;
        while next != u32::MAX {
            let boundary = SegmentBoundary::read(slots, next)?;
            let [text, locale, granularity] = boundary.source.map(StringId::new);
            let cursor = if let Some((source, cursor)) = replay
                && boundary.source == source
            {
                cursor
            } else {
                let string = |id| Strings::get_in(slots, units, id).ok_or(Fault::InvalidState);
                Segmenter::from_slots(string(locale)?, string(granularity)?)
                    .ok_or(SnapshotError::Invalid)?
                    .scan(string(text)?)
            };
            let cursor = cursor
                .at_boundary(boundary.index, || input.check())?
                .ok_or(SnapshotError::Invalid)?;
            replay = Some((boundary.source, cursor));
            let object = slots
                .get_mut(offset(next)?)
                .ok_or(Fault::Capacity)?
                .object_mut(ObjectId::new(next))?;
            let ObjectState::SegmentLink(link) = object.state else {
                return Err(SnapshotError::Invalid);
            };
            next = link;
            object.state = ObjectState::Unchecked(None);
        }
        Ok(())
    }

    fn check_locale<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        id: StringId,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let text = self.string(id)?;
        let mut work = input.traversal();
        if !canonical_locale(text, &mut || work.check())? {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    /// Methods always refer back to an existing object. A class constructor
    /// refers forward to its immutable own prototype. The realm separately
    /// checks the direction against the retained function's kind.
    fn check_home<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        index: u32,
        object: Object,
        home: ObjectId,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let kind = self.kind(home)?;
        if home.index() < index
            && matches!(kind, ObjectKind::Ordinary | ObjectKind::Function { .. })
        {
            return Ok(());
        }
        if home.index() <= index || !matches!(kind, ObjectKind::Ordinary) {
            return Err(SnapshotError::Invalid);
        }
        let mut next = object.last();
        while let Some(slot) = next {
            input.check()?;
            let Entry::Property(property) = self.slot(slot)? else {
                return Err(SnapshotError::Invalid);
            };
            next = property.previous_for(ObjectId::new(index), slot)?;
            if let PropertyKey::String(key) = property.key
                && self.string(key)? == b"prototype".map(u16::from)
                && property.fixed_object() == Some(home)
            {
                return Ok(());
            }
        }
        Err(SnapshotError::Invalid)
    }

    fn check_unmapped<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        object: Object,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let thrower = self.intrinsic_in(object.realm, Intrinsic::ThrowTypeError)?;
        self.check_permanent(input, object, &b"callee".map(u16::from), |kind| {
            matches!(kind, Kind::Accessor { get, set } if get == Some(thrower) && get == set)
        })
    }

    /// Require a non-enumerable, non-configurable own property of this brand.
    fn check_permanent<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        object: Object,
        name: &[u16],
        valid: impl Fn(Kind) -> bool,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let mut next = object.last();
        while let Some(index) = next {
            input.check()?;
            let Entry::Property(property) = self.slot(index)? else {
                return Err(SnapshotError::Invalid);
            };
            if let PropertyKey::String(key) = property.key
                && self.string(key)? == name
                && let Some(Stored::Own(Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind,
                })) = property.stored
                && valid(kind)
            {
                return Ok(());
            }
            next = property.previous();
        }
        Err(SnapshotError::Invalid)
    }

    fn check_intl_fallback<C>(
        &self,
        work: &mut Traversal<'_, H>,
        index: u32,
        realm: RealmId,
        fallback: SymbolId,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let original = ObjectId::new(index);
        if self.intrinsic_in(realm, Intrinsic::Intl)? != original {
            return Err(SnapshotError::Invalid);
        }
        if fallback.index().checked_add(1) != Some(index) {
            return Err(SnapshotError::Invalid);
        }
        let Entry::Symbol(_, Some(description)) = self.slot(fallback.index())? else {
            return Err(SnapshotError::Invalid);
        };
        work.check().map_err(Stop::fault)?;
        if !self
            .string(description)?
            .iter()
            .copied()
            .eq(INTL_FALLBACK.encode_utf16())
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    // Cache entries must be mutual and unique. Function properties and
    // prototypes are mutable guest data and cannot establish these links.
    fn check_bound(&self, index: u32, bound: Option<ObjectId>) -> Result<(), Fault<H::Error>> {
        if let Some(function) = bound
            && self.kind(function)? != ObjectKind::FormatFunction(ObjectId::new(index))
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn check_formatter(&self, index: u32, formatter: ObjectId) -> Result<(), Fault<H::Error>> {
        let (ObjectKind::DateTimeFormat { bound, .. }
        | ObjectKind::NumberFormat { bound, .. }
        | ObjectKind::Collator { bound, .. }) = self.kind(formatter)?
        else {
            return Err(Fault::InvalidState);
        };
        if bound != Some(ObjectId::new(index)) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    // JSON.stringify trusts this brand to bypass quoting. The object must
    // retain its sole immutable property and valid primitive JSON spelling.
    fn check_raw_json<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        object: Object,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let Entry::Property(Property {
            key: PropertyKey::String(key),
            stored:
                Some(Stored::Own(Descriptor {
                    configurable: false,
                    enumerable: true,
                    kind:
                        Kind::Data {
                            value: Value::String(text),
                            writable: false,
                        },
                })),
            place: PropertyPlace::Slot(_, None),
            ..
        }) = self.slot(object.last().ok_or(SnapshotError::Invalid)?)?
        else {
            return Err(SnapshotError::Invalid);
        };
        if object.prototype.extensible()
            || object.prototype.parent().is_some()
            || self.string(key)? != b"rawJSON".map(u16::from)
        {
            return Err(SnapshotError::Invalid);
        }
        // Only immutable spellings share proof. Check each wrapper's
        // descriptor and integrity independently before reaching here.
        let spelling = self.spelling_edit(text, self.floor)?;
        if spelling
            .marks
            .as_ref()
            .is_some_and(|m| m.raw_json.is_some())
        {
            return Ok(());
        }
        let raw = jillclimb_json::raw(spelling.units, || input.check()).map_err(|e| match e {
            jillclimb_json::ParseError::Syntax(_) => SnapshotError::Invalid,
            jillclimb_json::ParseError::Interrupted(e) => e,
            jillclimb_json::ParseError::Capacity => Fault::Capacity.into(),
            jillclimb_json::ParseError::Overflow => SnapshotError::from(Fault::Overflow),
        })?;
        spelling.mark_raw(raw);
        Ok(())
    }

    fn intern_raw_json(
        &mut self,
        host: &H,
        budget: &mut Budget,
        raw: jillclimb_json::Raw<'_>,
    ) -> Result<RawJsonId, Fault<H::Error>> {
        let id = self.intern(host, budget, raw.units())?;
        // Interning matches these exact units and can reuse a spelling
        // below the batch floor. Syntax facts survive rollback there.
        Ok(self.spelling_edit(id, None)?.mark_raw(raw))
    }

    pub async fn parse_raw_json(
        &mut self,
        id: StringId,
        work: impl jillclimb_json::Work<Error = Fault<H::Error>>,
    ) -> Result<RawWrapper<'_, H>, jillclimb_json::ParseError<Fault<H::Error>>> {
        let spelling = self
            .spelling_edit(id, None)
            .map_err(jillclimb_json::ParseError::Interrupted)?;
        let raw = pin!(jillclimb_json::raw_with(spelling.units, work)).await?;
        let source = RawSource::Stored(spelling.mark_raw(raw));
        Ok(RawWrapper { heap: self, source })
    }

    /// Only a successfully checked spelling contributes a cache entry.
    pub fn restored_pattern<E>(
        &mut self,
        source: StringId,
        flags: StringId,
    ) -> Result<Option<jillclimb_regexp::PendingSyntax<'_>>, SnapshotError<H::Error, E>> {
        let flags =
            jillclimb_regexp::Flags::parse(self.string(flags)?).ok_or(SnapshotError::Invalid)?;
        if source.index() >= jillclimb_string_unit::BASE {
            return Ok(Some(jillclimb_regexp::PendingSyntax::uncached(
                self.string(source)?,
                flags,
            )));
        }
        let index = offset(source.index())?;
        self.writable(index)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        slot.check_index(source.index(), self.cursor_owner)?;
        let Entry::String {
            start,
            end,
            validated,
            ..
        } = &mut slot.0
        else {
            return Err(Fault::InvalidState.into());
        };
        let units: &[u16] = self.units.read()?;
        let text = units
            .get(..self.cursor.units)
            .ok_or(Fault::Capacity)?
            .get(offset(*start)?..offset(*end)?)
            .ok_or(Fault::InvalidState)?;
        Ok(validated.patterns.missing(text, flags))
    }

    /// A host can exchange two string slots in place on a write request.
    /// Check the immutable range and hold that writable record through
    /// parsing and cleanup. No second host view can redirect the mark.
    fn spelling_edit(
        &mut self,
        id: StringId,
        floor: Option<Floor>,
    ) -> Result<SpellingEdit<'_>, Fault<H::Error>> {
        if id.index() >= jillclimb_string_unit::BASE {
            return Ok(SpellingEdit {
                id,
                units: self.string(id)?,
                marks: None,
            });
        }
        let index = offset(id.index())?;
        self.writable_from(index, floor)?;
        let Entry::String { start, end, .. } = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        let all: &[u16] = self.units.read()?;
        let units = all
            .get(..self.cursor.units)
            .ok_or(Fault::Capacity)?
            .get(offset(start)?..offset(end)?)
            .ok_or(Fault::InvalidState)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        slot.check_index(id.index(), self.cursor_owner)?;
        let Entry::String {
            start: first,
            end: last,
            validated,
            ..
        } = &mut slot.0
        else {
            return Err(Fault::InvalidState);
        };
        if (*first, *last) != (start, end) {
            return Err(Fault::InvalidState);
        }
        Ok(SpellingEdit {
            id,
            units,
            marks: Some(validated),
        })
    }

    fn check_property<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        object: Object,
        key: PropertyKey,
        live: bool,
    ) -> Result<Links, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        match key {
            PropertyKey::String(id) => {
                let units = self.string(id)?;
                if matches!(object.kind, ObjectKind::TypedArray { .. })
                    && jillclimb_typed_index::classify(units)?.is_some()
                {
                    return Err(SnapshotError::Invalid);
                }
                if let ObjectKind::Array { length, .. } = object.kind
                    && (units == LENGTH
                        || live && array_index(units).is_some_and(|i| i.get() >= length))
                {
                    return Err(SnapshotError::Invalid);
                }
                if let ObjectKind::String(text) = object.kind {
                    let length = encode(self.string(text)?.len())?;
                    if units == LENGTH || array_index(units).is_some_and(|i| i.get() < length) {
                        return Err(SnapshotError::Invalid);
                    }
                }
            }
            PropertyKey::Symbol(id) => {
                self.symbol(id)?;
            }
        }
        let slots = self.slots()?;
        if Property::search(slots, owner, object.last(), key, || input.check())?.is_some() {
            return Err(SnapshotError::Invalid);
        }
        Property::links(slots, owner, object.last(), key, || input.check())
    }
}

impl<H: HeapHost> Deref for OwnedHeap<H> {
    type Target = Heap<H>;
    fn deref(&self) -> &Heap<H> {
        self
    }
}

impl<H: HeapHost> DerefMut for OwnedHeap<H> {
    fn deref_mut(&mut self) -> &mut Heap<H> {
        self
    }
}

impl<H: HeapHost> Default for OwnedHeap<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Flat external slots. Only the heap can edit the generator queues.
pub type ObjectKind = jillclimb_object_kind::ObjectKind<PendingRequests>;

/// A fresh immutable iterator record. The record determines its intrinsic
/// prototype and whether it captures a next method.
#[derive(Clone, Copy)]
pub enum IteratorCapture {
    Wrapped(Option<ObjectId>),
    AsyncFromSync(Option<ObjectId>),
    Reject,
}

/// A new helper has no retained argument lists or previous yields.
#[derive(Clone, Copy, Debug)]
pub enum BufferedMode {
    Chunks(NonZeroU32),
    Windows { width: NonZeroU32, partial: bool },
}

pub type AsyncGenerator = jillclimb_object_kind::AsyncGenerator<PendingRequests>;
type Record = jillclimb_heap_record::Record<PendingRequests>;

/// A copied generator exposes observation only. The heap retains exclusive
/// access to the links accepted by the job arena's mutable operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingRequests(jillclimb_jobs::Requests<jillclimb_jobs::Stored<RequestOwner>>);

/// The staged FIFO cannot move and the selected heap layout cannot change.
pub struct PreparedSettlement<'a, H: jillclimb_jobs::JobHost> {
    owner: PendingGetter<()>,
    plan: jillclimb_jobs::SettlementPlan<'a, H>,
}

/// Heap authority for generator links and live promise queue operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestOwner(());

impl jillclimb_jobs::StoredRequestKey for RequestOwner {}

impl PendingRequests {
    pub const EMPTY: Self = Self(jillclimb_jobs::Requests::owned(RequestOwner(())));
    pub const fn count(self) -> u32 {
        self.0.count()
    }
    pub fn first<H>(
        self,
        jobs: &jillclimb_jobs::Jobs<H>,
        owner: ObjectId,
    ) -> Result<Option<jillclimb_jobs::Request>, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost,
    {
        jobs.first_request(owner, &self.0)
    }
    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
        jobs: &jillclimb_jobs::Jobs<H>,
        owner: ObjectId,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: jillclimb_jobs::JobHost,
        W: Writer,
    {
        self.0.write_snapshot(out, jobs, owner)
    }
}
impl Default for PendingRequests {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Body transitions of a synchronous generator. Completion has no successor.
#[derive(Clone, Copy)]
pub enum GeneratorStep {
    Start,
    Resume,
    Yield,
    Finish,
}

/// Before the first insertion neither the queue nor the heap has an
/// arena link. Keep the heap's checked payer and host through publication.
struct PromiseEdit<'a, H: HeapHost> {
    edit: jillclimb_jobs::PromiseEdit<'a, RequestOwner>,
    host: &'a H,
    budget: &'a mut Budget,
}

/// One checked transition of a live generator. Observers can copy its state
/// but cannot substitute a different request list in this slot.
pub struct GeneratorEdit<'a, H: HeapHost> {
    queue: &'a mut jillclimb_jobs::QueueOwner,
    host: &'a H,
    budget: &'a mut Budget,
    owner: ObjectId,
    state: &'a mut AsyncGenerator,
}

impl<'a, H: HeapHost> GeneratorEdit<'a, H> {
    /// Only the selected initial frame can complete this phase.
    pub fn prepare_close(self) -> Result<GeneratorClose<'a, H, AsyncGenerator>, Fault<H::Error>> {
        if *self.state != AsyncGenerator::SuspendedStart {
            return Err(Fault::InvalidState);
        }
        Ok(jillclimb_generator_close::prepare(
            self.host,
            self.budget,
            self.owner,
            self.state,
            AsyncGenerator::Completed,
        ))
    }

    /// Suspend after a yield or finish draining the completed body.
    pub const fn rest(self) -> Result<(), Fault<H::Error>> {
        *self.state = match *self.state {
            AsyncGenerator::Executing(queue) if queue.count() == 0 => {
                AsyncGenerator::SuspendedYield
            }
            AsyncGenerator::Draining(queue) if queue.count() == 0 => AsyncGenerator::Completed,
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Draining(_)
            | AsyncGenerator::Completed
            | AsyncGenerator::Executing(_) => return Err(Fault::InvalidState),
        };
        Ok(())
    }
}

impl<H: HeapHost + jillclimb_jobs::JobHost<RequestOwner = RequestOwner>> GeneratorEdit<'_, H> {
    pub fn enqueue(
        self,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        request: jillclimb_jobs::Request,
    ) -> Result<(), Fault<H::Error>> {
        let mut queue = match *self.state {
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Completed => PendingRequests::EMPTY,
            AsyncGenerator::Executing(queue) | AsyncGenerator::Draining(queue) => queue,
        };
        self.queue.push(
            jobs,
            self.host,
            self.budget,
            self.owner,
            &mut queue.0,
            request,
        )?;
        *self.state = match *self.state {
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Executing(_) => AsyncGenerator::Executing(queue),
            AsyncGenerator::Completed | AsyncGenerator::Draining(_) => {
                AsyncGenerator::Draining(queue)
            }
        };
        Ok(())
    }

    pub fn complete(
        self,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        done: bool,
    ) -> Result<jillclimb_jobs::Callbacks, Fault<H::Error>> {
        let mut queue = match *self.state {
            AsyncGenerator::Executing(queue) => queue,
            AsyncGenerator::Draining(queue) if done => queue,
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Draining(_)
            | AsyncGenerator::Completed => return Err(Fault::InvalidState),
        };
        self.queue.check(jobs)?;
        let request = jobs.pop_request(self.host, self.budget, self.owner, &mut queue.0)?;
        *self.state = if done {
            AsyncGenerator::Draining(queue)
        } else {
            AsyncGenerator::Executing(queue)
        };
        Ok(request.callbacks)
    }
}

/// Host-owned issuer of process-local identities for stateful extensions.
/// Its address distinguishes independent issuers. Counters never wrap.
pub struct ExtensionOwners(Issuer);

impl ExtensionOwners {
    pub const fn new() -> Self {
        Self(Issuer::new())
    }
}

impl Default for ExtensionOwners {
    fn default() -> Self {
        Self::new()
    }
}

/// Equality is the only observable operation. Never serialize an owner.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ExtensionOwner {
    serial: Identity,
}

/// The exclusive borrow protects the owner and its current registration list.
/// An operation consumes the borrow so the old head cannot be reused.
pub struct Registry<'a, H: HeapHost> {
    cleanup: ObjectId,
    heap: &'a mut Heap<H>,
    budget: &'a mut Budget,
    owner: ObjectId,
    last: Option<NonZeroU32>,
}

impl<H: HeapHost> Registry<'_, H> {
    /// Return `None` for invalid arguments before reserving any storage.
    pub async fn register(
        self,
        host: &H,
        target: Value,
        held: Value,
        token: Value,
    ) -> Result<Option<()>, Fault<H::Error>> {
        let budget = self.budget;
        let Some(target) = self.heap.weak_target(target)? else {
            return Ok(None);
        };
        let Some(holding) = Holding::new(target, held) else {
            return Ok(None);
        };
        let weak_token = self.heap.weak_target(token)?;
        if weak_token.is_none() && !matches!(token, Value::Undefined) {
            return Ok(None);
        }
        self.heap.check_value(held)?;
        pin!(self.heap.reserve(host, budget, 1, 0)).await?;
        let link = RegistrationLink::new(self.owner, self.heap.slot_count()?, self.last)?;
        self.heap.append_registration(
            host,
            budget,
            link,
            NewRegistration::Finalizer {
                cleanup: self.cleanup,
                holding,
                token: weak_token,
            },
        )?;
        Ok(Some(()))
    }

    /// The latest entry for a token determines membership. A cutoff
    /// removes all earlier registrations with one cancellable update.
    /// Return `None` for a token that cannot be held weakly.
    pub fn unregister(self, host: &H, token: Value) -> Result<Option<bool>, Fault<H::Error>> {
        let budget = self.budget;
        let Some(token) = self.heap.weak_target(token)? else {
            return Ok(None);
        };
        let mut next = self.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::FinalizationCell { link, cell, .. } = self.heap.slot(index.get())? else {
                return Err(Fault::InvalidState);
            };
            if link.owner() != self.owner {
                return Err(Fault::InvalidState);
            }
            if cell.token() == Some(token) {
                if matches!(cell, Cell::Removed(_)) {
                    return Ok(Some(false));
                }
                // The host supplies the writable view separately. Recheck
                // the chain and borrow just the registration being removed.
                let Entry::FinalizationCell {
                    link: current,
                    cell: live @ Cell::Registered { .. },
                    ..
                } = self.heap.slot_mut(offset(index.get())?)?
                else {
                    return Err(Fault::InvalidState);
                };
                if *current != link || live.token() != Some(token) {
                    return Err(Fault::InvalidState);
                }
                budget.check(host)?;
                *live = Cell::Removed(token);
                return Ok(Some(true));
            }
            next = link.previous();
        }
        Ok(Some(false))
    }
}

#[derive(Clone, Copy)]
enum NewRegistration {
    Resource {
        list: List,
        action: Action,
    },
    Finalizer {
        cleanup: ObjectId,
        holding: Holding,
        token: Option<Target>,
    },
}

/// A snapshot of a disposable stack at brand check. Registration captures
/// only the original identity so a getter cannot make us reuse an old head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disposable {
    arena: HeapIdentity,
    root: ObjectId,
    list: List,
    head: Option<ResourceId>,
}

impl Disposable {
    pub const fn root(self) -> ObjectId {
        self.root
    }

    pub const fn mode(self) -> Mode {
        self.list.mode()
    }

    pub fn owner(self) -> Option<ObjectId> {
        self.list.owner(self.root)
    }

    pub const fn resources(self) -> Resources {
        match self.list.mode() {
            Mode::Sync => Resources::Sync(ResourceRoot::new(self.root, self.arena)),
            Mode::Async => Resources::Async(ResourceRoot::new(self.root, self.arena)),
        }
    }
}

/// Only the current receiver can dispose or move the list.
struct OwnedStack {
    stack: Disposable,
    receiver: ObjectId,
}

impl OwnedStack {
    fn apply<E>(self, slots: &mut [HeapSlot], edit: StackEdit) -> Result<(), Fault<E>> {
        let Self { stack, receiver } = self;
        let alias = |id: ObjectId| {
            let slot = slots.get(offset(id.index())?).ok_or(Fault::Capacity)?;
            if !matches!(&slot.0, Entry::Object(object)
                if object.id == id
                && object.kind == ObjectKind::DisposableStack(Stack::Moved(stack.root)))
            {
                return Err(Fault::InvalidState);
            }
            Ok(())
        };
        if receiver != stack.root {
            alias(receiver)?;
        }
        let next = match edit {
            StackEdit::Dispose => stack.list.disposed(),
            StackEdit::Move(id) => {
                alias(id)?;
                stack.list.transferred(id)
            }
        };
        let object = slots
            .get_mut(offset(stack.root.index())?)
            .ok_or(Fault::Capacity)?
            .object_mut(stack.root)?;
        if object.kind != ObjectKind::DisposableStack(Stack::Original(stack.list))
            || object.cell_head()?.map(ResourceId) != stack.head
        {
            return Err(Fault::InvalidState);
        }
        object.kind = ObjectKind::DisposableStack(Stack::Original(next));
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum StackEdit {
    Dispose,
    Move(ObjectId),
}

/// Captures bind only the original identity. A cleanup cursor becomes
/// available when the owner commits disposal, using the then-current head.
#[derive(Clone, Copy, Debug)]
pub enum Resources {
    Sync(ResourceRoot<Method>),
    Async(ResourceRoot<Action>),
}

impl Resources {
    pub const fn register(self, capture: Capture) -> Registration {
        match self {
            Self::Sync(root) => Registration::Sync(root, capture),
            Self::Async(root) => Registration::Async(root, capture),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Registration {
    Sync(ResourceRoot<Method>, Capture),
    Async(ResourceRoot<Action>, Capture),
    Fallback {
        root: ResourceRoot<Action>,
        method: ObjectId,
        receiver: ObjectId,
    },
    Empty(ResourceRoot<Action>),
}

/// Registration binds the adopt closure to the current realm. Callers
/// cannot substitute the realm of the stack or of the callback.
#[derive(Clone, Copy, Debug)]
pub enum Capture {
    Use {
        method: ObjectId,
        receiver: ObjectId,
    },
    Adopt {
        method: ObjectId,
        value: Value,
    },
    Defer(ObjectId),
}

impl Capture {
    const fn bind(self, realm: RealmId) -> Action {
        Action::Call(match self {
            Self::Use { method, receiver } => Method::Use { method, receiver },
            Self::Adopt { method, value } => Method::Adopt {
                realm,
                method,
                value,
            },
            Self::Defer(method) => Method::Defer(method),
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct HeapIdentity(Identity);

impl core::fmt::Debug for HeapIdentity {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str("HeapIdentity")
    }
}

/// The caller retains the conversion state, not an editable destination.
#[derive(Clone, Copy, Debug)]
pub struct ImportShell(PendingGetter<(ObjectId, Option<u32>)>);

impl ImportShell {
    pub fn check<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (id, _) = self.0.enter(heap)?;
        heap.object(id)?.require_import_shell()
    }

    /// A getter may have entered another realm. Authorize the load before
    /// asking the host to reserve a job.
    pub fn prepare<H>(
        self,
        heap: &Heap<H>,
        name: ModuleName,
    ) -> Result<PreparedImport, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (promise, referrer) = self.0.enter(heap)?;
        let object = heap.object(promise)?;
        object.require_import_shell()?;
        let Some(referrer) = referrer
            .filter(|_| heap.realm() == RealmId::PRIMARY && object.realm == RealmId::PRIMARY)
        else {
            return Err(Fault::MissingCapability(
                jillclimb_policy::Capability::ModuleLoader,
            ));
        };
        let state = jillclimb_jobs::Import {
            promise,
            referrer,
            name,
        };
        Ok(PreparedImport(PendingGetter {
            owner: self.0.owner,
            state,
        }))
    }
}

/// A queued import is an observation, not permission to queue another.
pub struct PreparedImport(PendingGetter<jillclimb_jobs::Import>);

impl PreparedImport {
    fn enter<H>(self, heap: &Heap<H>) -> Result<jillclimb_jobs::Import, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.enter(heap)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingGetter<T> {
    owner: HeapIdentity,
    state: T,
}

impl<T> PendingGetter<T> {
    /// Check the issuing heap before dispatch without exposing the saved state.
    pub const fn owner(&self) -> PendingGetter<()> {
        PendingGetter {
            owner: self.owner,
            state: (),
        }
    }

    pub fn enter<H>(self, heap: &Heap<H>) -> Result<T, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.floor.is_some() || heap.cursor_owner != Some(self.owner) {
            return Err(Fault::InvalidState);
        }
        Ok(self.state)
    }
}

impl PendingGetter<RealmId> {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.owner = HeapIdentity(gc.cursor_owner(self.owner.0)?);
        self.state = RealmId::new(gc.index(Space::Heap, self.state.index())?);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ResourceOwner {
    arena: HeapIdentity,
    id: ObjectId,
}

impl ResourceOwner {
    fn resolve<E>(self, arena: Option<HeapIdentity>) -> Result<ObjectId, Fault<E>> {
        if Some(self.arena) != arena {
            return Err(Fault::InvalidState);
        }
        Ok(self.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResourceRoot<A> {
    owner: ResourceOwner,
    kind: core::marker::PhantomData<A>,
}

impl<A> ResourceRoot<A> {
    const fn new(id: ObjectId, arena: HeapIdentity) -> Self {
        Self {
            owner: ResourceOwner { arena, id },
            kind: core::marker::PhantomData,
        }
    }

    fn cursor(self, next: Option<ResourceId>) -> Option<ResourceCursor<A>> {
        next.map(|id| ResourceCursor { root: self, id })
    }
}

/// Each continuation advances within the same list and disposal mode.
/// The underlying host slot and its backward link are checked on access.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResourceCursor<A> {
    root: ResourceRoot<A>,
    id: ResourceId,
}

impl<A> ResourceCursor<A> {
    pub const fn index(&self) -> u32 {
        self.id.0.get()
    }

    /// Both adopt methods run the closure in its registering realm. Resolve
    /// that realm only from this heap's own list and check the payer again
    /// for cancellation after the last borrowed view.
    fn dispatch<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(Action, Option<Self>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.require_published()?;
        heap.check_payer(budget)?;
        let owner = self.root.owner.resolve(heap.cursor_owner)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let Entry::Resource { link, action, .. } = heap.slot(self.index())? else {
            return Err(Fault::InvalidState);
        };
        if link.owner() != owner {
            return Err(Fault::InvalidState);
        }
        let previous = link.previous().map(ResourceId);
        let realm = if let Action::Call(Method::Adopt { realm, .. }) = action {
            heap.global_scope(realm)?;
            realm
        } else {
            heap.realm()
        };
        budget.check(host)?;
        heap.cursor.realm = realm;
        Ok((action, self.root.cursor(previous)))
    }
}

impl ResourceCursor<Method> {
    pub fn enter<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(Method, Option<Self>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (Action::Call(method), previous) = self.dispatch(host, budget, heap)? else {
            return Err(Fault::InvalidState);
        };
        Ok((method, previous))
    }
}

impl ResourceCursor<Action> {
    pub fn enter<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(Action, Option<Self>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.dispatch(host, budget, heap)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResourceId(NonZeroU32);

/// A completed callback index borrows its heap until the last lookup.
/// No proxy revocation or retargeting can intervene.
/// Checked by `//tests/suites/job_snapshot:realm_clients`.
pub struct JobRealms<'a, H: HeapHost>(&'a mut Heap<H>);

impl<H: HeapHost> JobRealms<'_, H> {
    /// Internal await handlers need a separate source check.
    pub fn indexed_job_realm(&self, target: ObjectId) -> Result<Option<RealmId>, Fault<H::Error>> {
        self.0.indexed_job_realm(target)
    }

    pub const fn links(&mut self) -> JobLinks<'_, H> {
        JobLinks::new(self.0)
    }
}

impl<H: HeapHost> Deref for JobRealms<'_, H> {
    type Target = Heap<H>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

/// A queued import and, if necessary, its evaluation. Hold the actual
/// promise slots until the queue has changed, without allowing a caller to
/// replace either promise or write a stale copy back after an await.
pub struct ImportDelivery<'a, H: jillclimb_jobs::JobHost> {
    jobs: &'a mut jillclimb_jobs::Jobs<H>,
    owner: &'a mut jillclimb_jobs::Promise,
    target: ImportTarget<'a>,
}

impl<'a, H: HeapHost + jillclimb_jobs::JobHost<RequestOwner = RequestOwner>> ImportDelivery<'a, H> {
    pub fn ready(
        heap: &'a mut Heap<H>,
        jobs: &'a mut jillclimb_jobs::Jobs<H>,
        owner: ObjectId,
        result: Result<ObjectId, Value>,
    ) -> Result<Self, Fault<H::Error>> {
        heap.require_published()?;
        heap.jobs.check(jobs)?;
        let promise = Self::promise(heap.object_mut(owner)?, owner)?;
        Ok(Self {
            jobs,
            owner: promise,
            target: ImportTarget::Ready(result),
        })
    }

    pub fn evaluating(
        heap: &'a mut Heap<H>,
        jobs: &'a mut jillclimb_jobs::Jobs<H>,
        owner: ObjectId,
        source: ObjectId,
        namespace: ObjectId,
    ) -> Result<Self, Fault<H::Error>> {
        heap.require_published()?;
        heap.jobs.check(jobs)?;
        let a = offset(owner.index())?;
        let b = offset(source.index())?;
        heap.writable(a)?;
        heap.writable(b)?;
        let [first, second] = heap
            .available_slots()?
            .get_disjoint_mut([a, b])
            .map_err(|_| Fault::InvalidState)?;
        let first = first.object_mut(owner)?;
        let second = second.object_mut(source)?;
        let owner = Self::promise(first, owner)?;
        let evaluation = Self::promise(second, source)?;
        Ok(Self {
            jobs,
            owner,
            target: ImportTarget::Evaluation {
                evaluation,
                namespace,
            },
        })
    }

    /// The queue uses the promise's resolver identity, not the slot index.
    /// A replaced payload must not redirect a delivery to another object.
    fn promise(
        object: &'a mut Object,
        id: ObjectId,
    ) -> Result<&'a mut jillclimb_jobs::Promise, Fault<H::Error>> {
        let ObjectKind::Promise(promise) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        if promise.id() != id {
            return Err(Fault::InvalidState);
        }
        Ok(promise)
    }

    /// No fallible heap write remains after inserting the job.
    pub fn enqueue(self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        // Collection may have reclaimed retired resolver slots.
        // Check the round bound against the funded meter on these loans.
        let spent = budget.used(Resource::Fuel);
        if !self.owner.valid_idle(self.owner.id(), spent)
            || matches!(&self.target, ImportTarget::Evaluation { evaluation, .. }
                if !evaluation.valid_idle(evaluation.id(), spent))
        {
            return Err(Fault::InvalidState);
        }
        match self.target {
            ImportTarget::Ready(result) => {
                self.jobs
                    .imported(&RequestOwner(()), host, budget, self.owner, result)
            }
            ImportTarget::Evaluation {
                evaluation,
                namespace,
            } => self.jobs.await_import(
                &RequestOwner(()),
                host,
                budget,
                self.owner,
                evaluation,
                namespace,
            ),
        }
    }
}

enum ImportTarget<'a> {
    Ready(Result<ObjectId, Value>),
    Evaluation {
        evaluation: &'a mut jillclimb_jobs::Promise,
        namespace: ObjectId,
    },
}

/// Paired settlement handlers for a single suspension.
pub struct AwaitHandlers {
    pub realm: RealmId,
    pub source: ObjectId,
    pub owner: ObjectId,
    pub reject: ObjectId,
    pub output: Option<jillclimb_jobs::Callbacks>,
}

/// The checked writable handlers of one settled suspension. Dropping the
/// borrow leaves both active. Completion can retire only this pair.
pub struct AwaitResume<'a, H: HeapHost> {
    host: &'a H,
    payer: Account,
    arena: Option<HeapIdentity>,
    slots: [&'a mut ObjectKind; 2],
    owner: ObjectId,
    output: Option<jillclimb_jobs::Callbacks>,
    rejected: bool,
}

impl<H: HeapHost> AwaitResume<'_, H> {
    pub const fn owner(&self) -> ObjectId {
        self.owner
    }

    /// Restoring the suspended stack needs its meter between admission
    /// and retirement. Rejoin that account before consuming either slot.
    pub fn complete(
        self,
        budget: &mut Budget,
        output: Option<jillclimb_jobs::AwaitOutput>,
    ) -> Result<bool, Fault<H::Error>> {
        self.payer.check(budget)?;
        let output = match output {
            Some(work) => {
                let arena = self.arena.ok_or(Fault::InvalidState)?;
                Some(work.enter(arena.0).ok_or(Fault::InvalidState)?)
            }
            None => None,
        };
        if self.output != output {
            return Err(Fault::InvalidState);
        }
        budget.check(self.host)?;
        for slot in self.slots {
            *slot = ObjectKind::Ordinary;
        }
        Ok(self.rejected)
    }
}

impl AwaitHandlers {
    /// Only one matching reaction can activate a freshly decoded pair.
    pub fn link<H>(
        heap: &mut JobLinks<'_, H>,
        source: ObjectId,
        owner: ObjectId,
        reject: ObjectId,
    ) -> Result<jillclimb_jobs::Reactions, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let pair = Self::read(heap, owner, false)?;
        if pair.source != source || pair.reject != reject {
            return Err(Fault::InvalidState);
        }
        let [fulfilled, rejected] = pair.slots(heap.0, false)?;
        let [yes, no] = pair.kinds(true);
        *fulfilled = yes;
        *rejected = no;
        Ok(jillclimb_jobs::Reactions::Await {
            fulfilled: owner,
            rejected: pair.reject,
        })
    }

    /// Resolve either issued handler. No guest reference can name
    /// these slots through an ordinary heap lookup.
    pub fn active<H>(heap: &Heap<H>, handler: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(ObjectKind::Await { handler: role, .. }) = heap.object_at(handler.index())? else {
            return Err(Fault::InvalidState);
        };
        let owner = match role {
            AwaitHandler::Fulfill { .. } => handler,
            AwaitHandler::Reject { owner } => owner,
        };
        let pair = Self::read(heap, owner, true)?;
        if matches!(role, AwaitHandler::Reject { .. }) && pair.reject != handler {
            return Err(Fault::InvalidState);
        }
        Ok(pair)
    }

    /// Check the source and secure both writes before consuming the
    /// suspension. Neither handler is exposed as a mutable record.
    pub fn resume<'a, H>(
        host: &'a H,
        budget: &mut Budget,
        heap: &'a mut Heap<H>,
        handler: ObjectId,
        sent: Value,
    ) -> Result<AwaitResume<'a, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let payer = heap.funded(budget)?.account();
        let pair = Self::active(heap, handler)?;
        let rejected = handler == pair.reject;
        let ObjectKind::Promise(promise) = heap.kind(pair.source)? else {
            return Err(Fault::InvalidState);
        };
        let matches = match promise.result() {
            Some(jillclimb_jobs::Settlement::Fulfilled(value)) => {
                !rejected && sent.same_value(value)
            }
            Some(jillclimb_jobs::Settlement::Rejected(value)) => rejected && sent.same_value(value),
            None => false,
        };
        if !matches || promise.id() != pair.source || pair.realm != heap.realm() {
            return Err(Fault::InvalidState);
        }
        let resume = AwaitResume {
            host,
            payer,
            arena: if heap.floor.is_none() {
                heap.cursor_owner
            } else {
                None
            },
            slots: pair.slots(heap, true)?,
            owner: pair.owner,
            output: pair.output,
            rejected,
        };
        budget.check(host)?;
        Ok(resume)
    }

    fn kinds(&self, linked: bool) -> [ObjectKind; 2] {
        [
            AwaitHandler::Fulfill {
                reject: self.reject,
                output: self.output,
            },
            AwaitHandler::Reject { owner: self.owner },
        ]
        .map(|handler| ObjectKind::Await {
            source: self.source,
            handler,
            linked,
        })
    }

    /// A host can change or shorten a view between read and write.
    fn slots<'a, H>(
        &self,
        heap: &'a mut Heap<H>,
        linked: bool,
    ) -> Result<[&'a mut ObjectKind; 2], Fault<H::Error>>
    where
        H: HeapHost,
    {
        let a = offset(self.owner.index())?;
        let b = offset(self.reject.index())?;
        heap.writable(a)?;
        heap.writable(b)?;
        let [first, second] = heap
            .available_slots()?
            .get_disjoint_mut([a, b])
            .map_err(|_| Fault::Capacity)?;
        let first = first.object_mut(self.owner)?;
        let second = second.object_mut(self.reject)?;
        let [yes, no] = self.kinds(linked);
        if first.realm != self.realm
            || second.realm != self.realm
            || first.kind != yes
            || second.kind != no
        {
            return Err(Fault::InvalidState);
        }
        Ok([&mut first.kind, &mut second.kind])
    }

    fn read<H>(heap: &Heap<H>, owner: ObjectId, active: bool) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(ObjectKind::Await {
            source,
            handler: AwaitHandler::Fulfill { reject, output },
            linked,
        }) = heap.object_at(owner.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if active != linked
            || source.index() >= owner.index()
            || owner.index() >= reject.index()
            || output.is_some_and(|pair| pair.reject.index() >= owner.index())
            || heap.object_at(reject.index())?
                != Some(ObjectKind::Await {
                    source,
                    handler: AwaitHandler::Reject { owner },
                    linked,
                })
        {
            return Err(Fault::InvalidState);
        }
        // Await creates its pair in the running context. PromiseResolve
        // can return a foreign promise with a matching constructor.
        let realm = heap.await_realm(owner)?;
        if heap.await_realm(reject)? != realm {
            return Err(Fault::InvalidState);
        }
        if let Some(callbacks) = output
            && heap.realm_of(callbacks.resolve)? != realm
        {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            realm,
            source,
            owner,
            reject,
            output,
        })
    }
}

/// Job restoration cannot replace an object's kind, realm or callback
/// target. The resolving pair determines the destination of a queue update.
pub struct JobLinks<'a, H: HeapHost>(&'a mut Heap<H>, Option<Account>);

impl<'a, H: HeapHost> JobLinks<'a, H> {
    pub const fn new(heap: &'a mut Heap<H>) -> Self {
        Self(heap, None)
    }

    pub fn index_job_realms<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<JobRealms<'_, H>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        self.0.index_job_realms(input)
    }

    pub fn restore_requests(
        &mut self,
        restored: jillclimb_jobs::RestoredRequests,
        expected: AsyncGenerator,
    ) -> Result<(), Fault<H::Error>> {
        self.0.restore_requests(restored, expected)
    }

    pub fn reserve_request_result(
        &mut self,
        request: jillclimb_jobs::RequestResult<'_>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.0.reserve_request_result(request)
    }

    pub fn update_promise(
        &mut self,
        jobs: &jillclimb_jobs::Restore<'_, H>,
        promise: jillclimb_jobs::Promise,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost,
    {
        let (object, owner) = self.0.object_and_queue(promise.id())?;
        let ObjectKind::Promise(slot) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        jobs.relink(slot.edit_with(&RequestOwner(()), owner), promise, self.1)
    }
}

impl<H: HeapHost> Deref for JobLinks<'_, H> {
    type Target = Heap<H>;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

/// Only keyed rows encountered as unbound can have gained authority in
/// this prefix. Undo on the original loan without another provider call.
struct RestoringGrants<'a> {
    slots: &'a mut [HeapSlot],
    end: usize,
}

impl RestoringGrants<'_> {
    fn commit(mut self) -> bool {
        core::mem::take(&mut self.end) != 0
    }
}

impl Drop for RestoringGrants<'_> {
    fn drop(&mut self) {
        for row in self.slots.iter_mut().take(self.end) {
            if let Entry::Object(object) = &mut row.0
                && matches!(object.kind.host_brand(), Some(HostCallable::Keyed(_)))
                && matches!(object.state, ObjectState::Resolved(_))
            {
                object.state = ObjectState::Checked(None);
            }
        }
    }
}

/// Opaque typed storage for one heap record.
#[derive(Clone, Copy, Default)]
pub struct HeapSlot(Entry);

impl HeapSlot {
    fn link_string<E>(slots: &mut [Self], child: &Index, id: StringId) -> Result<(), Fault<E>> {
        if let Some(parent) = child.parent() {
            let slot = slots
                .get_mut(offset(parent.index())?)
                .ok_or(Fault::Capacity)?;
            let Entry::String {
                index,
                slot: actual,
                ..
            } = &mut slot.0
            else {
                return Err(Fault::InvalidState);
            };
            if *actual != parent.index() {
                return Err(Fault::InvalidState);
            }
            index.link(child, id)?;
        }
        Ok(())
    }

    fn vacancy<E>(&self, owner: Option<HeapIdentity>, index: usize) -> Result<(), Fault<E>> {
        let Entry::VacantRoot(vacancy) = self.0 else {
            return Err(Fault::InvalidState);
        };
        vacancy.check(owner, encode(index)?)
    }

    /// A host may reorder equally shaped objects even if its mutable slice
    /// has the expected address and extent. Bind each edit to the live row.
    fn object_mut<E>(&mut self, id: ObjectId) -> Result<&mut Object, Fault<E>> {
        let Entry::Object(object) = &mut self.0 else {
            return Err(Fault::InvalidState);
        };
        if object.id != id {
            return Err(Fault::InvalidState);
        }
        Ok(object)
    }

    /// The wire omits the inverse link. Do not authenticate a displaced
    /// root as the owner of this live object or well-known symbol.
    fn check_root_link<E>(&self, slots: &[Self]) -> Result<(), Fault<E>> {
        let (root, target) = if let Entry::Object(object) = &self.0 {
            let ObjectRole::Original(name) = object.prototype.flags().role else {
                return Ok(());
            };
            (intrinsic_id(slots, object.realm, name)?, object.id.index())
        } else if let Entry::WellKnown { name, id, .. } = &self.0 {
            let Some(Self(Entry::Root(root))) = slots.get(saved_symbol_index(slots, *name)?) else {
                return Err(Fault::InvalidState);
            };
            (Some(root), id.index())
        } else {
            return Ok(());
        };
        if root != Some(&target) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn check_index<E>(&self, index: u32, owner: Option<HeapIdentity>) -> Result<(), Fault<E>> {
        if let Entry::BoundReceiver { place, .. }
        | Entry::Export(place, _)
        | Entry::Namespace(place, _)
        | Entry::BoundArgument(place, _)
        | Entry::JointItem(_, _, place)
        | Entry::ForInKey(_, _, place)
        | Entry::ForIn(_, _, ParkedToken { place, .. })
        | Entry::Argument {
            token: ParkedToken { place, .. },
            ..
        } = &self.0
        {
            return place.check(index, owner);
        }
        if let Entry::Parameter(cell) = &self.0 {
            return cell.check(index, owner);
        }
        if let Entry::Object(object) = &self.0 {
            object.check_function(owner)?;
        }
        if matches!(self.0, Entry::Realm(link) if !link.at(index)) {
            return Err(Fault::InvalidState);
        }
        if matches!(&self.0, Entry::Object(object) if object.id.index() != index)
            || matches!(&self.0, Entry::NamespaceOwner { id, .. } if id.index() != index)
            || matches!(&self.0, Entry::Property(p) if !p.place.at(index))
            || matches!(&self.0, Entry::Private(link, _) if link.slot().get() != index)
            || matches!(&self.0, Entry::String { slot, .. } if *slot != index)
            || matches!(&self.0, Entry::Unindexed(PendingString { id, .. }) if id.index() != index)
            || matches!(&self.0, Entry::WellKnown { id, .. } | Entry::Symbol(id, _) | Entry::RegisteredSymbol(id, ..) if id.index() != index)
            || matches!(&self.0, Entry::Resource { arena, link, .. } | Entry::FinalizationCell { arena, link, .. }
                if Some(*arena) != owner || link.slot().get() != index)
            || matches!(&self.0,
                Entry::ClassField(FieldLink { slot, .. })
                    | Entry::Template { slot, .. }
                    | Entry::RegExpHead(slot, _)
                    | Entry::RegExpTail(slot, _)
                    | Entry::DurationTail(slot, _) if slot.get() != index)
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

/// The preview used to build a combinator result is the only transition
/// that may publish it. A batch cannot choose another slot or polarity.
pub struct ElementStep {
    callback: PendingGetter<ObjectId>,
    group: jillclimb_promise_elements::Group,
    next: jillclimb_promise_elements::Element,
    closing: bool,
}

impl ElementStep {
    pub const fn closed(&self) -> Option<jillclimb_promise_elements::ClosedGroup> {
        if let Some(group) = self.next.group() {
            group.closed()
        } else {
            self.group.closed()
        }
    }

    pub const fn next(&self) -> jillclimb_promise_elements::Element {
        self.next
    }

    fn apply<E>(self, slots: &mut [HeapSlot]) -> Result<(), Fault<E>> {
        let owner = self.next.id();
        if self.callback.state != owner {
            let id = self.callback.state;
            let row = slots.get_mut(offset(id.index())?).ok_or(Fault::Capacity)?;
            if row.object_mut(id)?.kind
                != ObjectKind::PromiseFunction(jillclimb_jobs::Function::RejectElement(owner))
            {
                return Err(Fault::InvalidState);
            }
        }
        if element(slots, self.next.first())?.group() != Some(self.group) {
            return Err(Fault::InvalidState);
        }
        let live = element(slots, owner)?;
        if live.first() != self.next.first() || live.previous() != self.next.previous() {
            return Err(Fault::InvalidState);
        }
        // Closing preserves the result already used in the array. Capturing
        // requires the one-shot flag to remain clear on the writable slot.
        let expected = if self.closing {
            self.next.result()
        } else {
            None
        };
        let unchanged = match (live.result(), expected) {
            (None, None) => true,
            (Some(Ok(x)), Some(Ok(y))) | (Some(Err(x)), Some(Err(y))) => x.same_value(y),
            (None, Some(_))
            | (Some(_), None)
            | (Some(Ok(_)), Some(Err(_)))
            | (Some(Err(_)), Some(Ok(_))) => false,
        };
        if !unchanged {
            return Err(Fault::InvalidState);
        }
        *live = self.next;
        Ok(())
    }
}

/// Only progress changes after publication. The count, capture order
/// and zip mode belong to the original helper.
#[derive(Clone, Copy, Debug)]
pub enum JointStep {
    Enter,
    YieldConcat(ActiveIterator),
    YieldZip,
    Complete,
}

impl JointStep {
    fn apply<E>(self, object: &mut Object) -> Result<(), Fault<E>> {
        let ObjectKind::JointIterator(joint) = &mut object.kind else {
            return Err(Fault::InvalidState);
        };
        match self {
            Self::Enter => {
                if !matches!(
                    joint.state,
                    GeneratorState::SuspendedStart | GeneratorState::SuspendedYield
                ) {
                    return Err(Fault::InvalidState);
                }
                joint.state = GeneratorState::Executing;
            }
            Self::YieldConcat(active) => {
                let JointKind::Concat(previous) = joint.kind else {
                    return Err(Fault::InvalidState);
                };
                // Empty inputs can be skipped. A repeated input must use
                // the same iterator and originally captured method.
                if joint.state != GeneratorState::Executing
                    || active.index >= joint.count
                    || previous.is_some_and(|old| active.index <= old.index && active != old)
                {
                    return Err(Fault::InvalidState);
                }
                joint.kind = JointKind::Concat(Some(active));
                joint.state = GeneratorState::SuspendedYield;
            }
            Self::YieldZip => {
                let ObjectState::Zip(Some(live)) = object.state else {
                    return Err(Fault::InvalidState);
                };
                let (JointKind::Zip(mode) | JointKind::Keyed(mode)) = joint.kind else {
                    return Err(Fault::InvalidState);
                };
                if joint.state != GeneratorState::Executing
                    || (mode != ZipMode::Longest && live.get() != joint.count)
                {
                    return Err(Fault::InvalidState);
                }
                joint.state = GeneratorState::SuspendedYield;
            }
            Self::Complete => {
                if joint.state == GeneratorState::SuspendedYield {
                    return Err(Fault::InvalidState);
                }
                if matches!(joint.kind, JointKind::Concat(_)) {
                    joint.kind = JointKind::Concat(None);
                }
                joint.state = GeneratorState::Completed;
            }
        }
        Ok(())
    }
}

/// The owner and invocation scope are fixed until the final cell is published.
/// Only cell appends can grow the borrowed heap, so the group stays contiguous.
pub struct ParameterMap<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    owner: ObjectId,
    scope: NonZeroU32,
}

impl<H: HeapHost> ParameterMap<'_, H> {
    pub const fn heap(&self) -> &Heap<H> {
        self.heap
    }

    /// Link a newly created arguments index to a parameter cell. The cell
    /// remains live for closures even when the index is deleted or detached.
    pub fn link(
        &mut self,
        host: &H,
        budget: &mut Budget,
        key: StringId,
    ) -> Result<ParameterId, Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        let owner = self.owner;
        let scope = self.scope.get();
        let heap = &mut *self.heap;
        let object = heap.object(owner)?;
        if array_index(heap.string(key)?).is_none() {
            return Err(Fault::InvalidState);
        }
        let Some(Located {
            index: Some(index),
            descriptor,
        }) = heap
            .locate(host, budget, owner, object, PropertyKey::String(key))
            .map_err(Fault::widen)?
        else {
            return Err(Fault::InvalidState);
        };
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            return Err(Fault::InvalidState);
        };
        let pos = offset(index)?;
        heap.writable(pos)?;
        let end = heap.cursor.slots;
        let id = ParameterId::new(encode(end)?).ok_or(Fault::InvalidState)?;
        let count = heap
            .cursor
            .parameters
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        let next = end.checked_add(1).ok_or(Fault::Overflow)?;
        let arena = heap.identify_cursors()?;
        let slots = heap.available_slots()?;
        let [source, slot, cell] = slots
            .get_disjoint_mut([offset(owner.index())?, pos, end])
            .map_err(|_| Fault::Capacity)?;
        let Entry::Property(property) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        let live = source.object_mut(owner)?;
        let Some(Stored::Own(current)) = property.stored else {
            return Err(Fault::InvalidState);
        };
        if !matches!(live.kind, ObjectKind::Arguments { mapped: true })
            || live.last != object.last
            || !property.place.at(index)
            || property.owner != owner
            || property.key != PropertyKey::String(key)
            || current.enumerable != descriptor.enumerable
            || current.configurable != descriptor.configurable
            || !matches!(current.kind, Kind::Data { writable: true, value: actual } if actual.same_value(value))
        {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        cell.0 = Entry::Parameter(ParameterCell {
            alias: None,
            arena,
            id,
            record: Parameter {
                property: index,
                scope,
                value,
            },
        });
        property.stored = Some(Stored::Mapped {
            id,
            configurable: descriptor.configurable,
            enumerable: descriptor.enumerable,
        });
        heap.cursor.owns_tail = true;
        heap.cursor.parameters = count;
        heap.cursor.last_parameter = Some(id);
        heap.cursor.slots = next;
        Ok(id)
    }
}

/// Original argument index and function scope for a parameter binding.
pub struct ParameterSite {
    pub scope: u32,
    pub owner: ObjectId,
    pub index: u32,
}

/// Index distinct (name, program, function) claims in unpublished parameter
/// cells. Every invocation of the same code must agree on the mapped index.
#[derive(Default)]
pub struct ParameterIndex {
    root: Option<ParameterId>,
}

impl ParameterIndex {
    /// First insert all cells. Then visit each function's declarations in
    /// reverse formal order. Only the last occurrence can own an alias.
    pub fn record<H, R>(
        &mut self,
        heap: &mut Heap<H>,
        input: &mut Decoder<'_, H, R>,
        key: [u32; 3],
        index: u32,
        cell: Option<ParameterId>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        let [name, program, function] = key;
        let mut bits =
            u128::from(name) | (u128::from(program) << 32) | (u128::from(function) << 64);
        let mut next = self.root;
        // At most one edge per key bit, plus the terminal node.
        for _ in 0..=96 {
            input.check()?;
            let Some(id) = next else {
                if let Some(id) = cell {
                    let Entry::Parameter(record) = heap.slot_mut(offset(id.index())?)? else {
                        return Err(SnapshotError::Invalid);
                    };
                    record.read(id.index())?;
                    record.alias = Some(Alias {
                        key,
                        index,
                        checked: false,
                        children: [None; 2],
                    });
                    if self.root.is_none() {
                        self.root = cell;
                    }
                }
                return Ok(());
            };
            let Entry::Parameter(record) = heap.slot_mut(offset(id.index())?)? else {
                return Err(SnapshotError::Invalid);
            };
            record.read(id.index())?;
            let node = record.alias.as_mut().ok_or(SnapshotError::Invalid)?;
            if node.key == key {
                if !node.checked && node.index != index {
                    return Err(SnapshotError::Invalid);
                }
                if cell.is_none() {
                    node.checked = true;
                }
                return Ok(());
            }
            let edge = node
                .children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            next = *edge;
            if next.is_none() {
                *edge = cell;
            }
            bits >>= 1;
        }
        Err(SnapshotError::Invalid)
    }
}

#[derive(Clone, Copy)]
struct Alias {
    key: [u32; 3],
    children: [Option<ParameterId>; 2],
    index: u32,
    checked: bool,
}

struct ParameterGroup {
    scope: u32,
    owner: ObjectId,
    last: u32,
}

/// Function table coordinates for an instance field. Its constructor and
/// initializer always have the same program and lexical capture.
pub struct FieldFunctions {
    pub program: u32,
    pub class: u32,
    pub initializer: u32,
}

#[derive(Clone, Copy)]
enum ClassMember {
    Field,
    InstanceMethod,
    StaticMethod,
}

#[derive(Clone, Copy)]
struct FieldLink {
    slot: NonZeroU32,
    field: ClassField,
    ordinal: u32,
    previous: Option<u32>,
    // Only used during restore. Neither link order nor wire format changes.
    children: [Option<u32>; 2],
    following: u32,
}

/// An instruction offset in a retained realm-local program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TemplateSite {
    pub program: u32,
    pub target: u32,
}

/// The write boundary also determines whether relocation preserves every
/// unpublished slot. Reserved transactions can hold scratch at the far end.
#[derive(Clone, Copy)]
enum Floor {
    Reserved(usize),
    Prefix(usize),
}

struct Part<I>(I);

impl<H, I> Generate<H> for Part<I>
where
    H: Host,
    I: Iterator<Item = u16> + Send,
{
    async fn generate(
        self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        output: &mut UnitWriter<'_>,
    ) -> Result<(), Fault<H::Error>> {
        for unit in self.0 {
            budget.charge_fuel(host, 1).await?;
            output.push(unit).map_err(Fault::widen)?;
        }
        Ok(())
    }
}

/// An invalid escape omits only the cooked spelling.
pub struct TemplateStrings<'a> {
    pub cooked: Option<EncodedUnits<'a>>,
    pub raw: EncodedUnits<'a>,
}

/// Immutable text from the two arrays being linked to retained code.
pub struct TemplatePart<'a> {
    pub site: TemplateSite,
    pub length: u32,
    pub index: u32,
    pub cooked: Option<&'a [u16]>,
    pub raw: &'a [u16],
}

// This separate buffer never forms part of the guest object graph.
struct Work<S> {
    slots: Storage<S>,
    used: usize,
}

impl<S> Work<S> {
    const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            used: 0,
        }
    }

    /// Preserve the live prefix in private storage until every fallible
    /// step of a capture or append succeeds.
    async fn grow<H>(
        &self,
        host: &H,
        guard: &mut Reservation<'_>,
        required: usize,
    ) -> Result<Option<Storage<S>>, Fault<H::Error>>
    where
        H: HeapHost<HeapSlots = S>,
        S: AsRef<[HeapSlot]> + AsMut<[HeapSlot]>,
    {
        let capacity = guard.growth::<HeapSlot, _>(self.slots.capacity(), required, usize::MAX)?;
        if capacity == self.slots.capacity() {
            return Ok(None);
        }
        let buffer =
            pin!(guard.extend_storage(host, capacity, || host.heap_slots(capacity))).await?;
        let mut slots = Storage::accepted(buffer, capacity);
        let live = self.slots.read()?.get(..self.used).ok_or(Fault::Capacity)?;
        copy(host, guard, live, slots.write()?)?;
        Ok(Some(slots))
    }

    fn replace<E>(
        &mut self,
        guard: Reservation<'_>,
        slots: Option<Storage<S>>,
        used: usize,
    ) -> Result<(), Fault<E>> {
        if let Some(slots) = slots {
            // Publish the funded prefix before retiring the old buffer. An
            // unwind must leave the original frame and cursor active.
            let old = byte_size(self.slots.capacity(), 0)?;
            guard.replace_storage(&mut self.slots, slots, old)?;
        } else {
            guard.keep();
        }
        self.used = used;
        Ok(())
    }
}

/// Ordinary `@@hasInstance` lookups can share arbitrarily long prototype
/// suffixes. Only a lookup ending in ordinary delegation can start another
/// walk in this borrow. A getter, proxy or custom method ends the borrow.
pub struct InstancePath<'a, H: HeapHost> {
    heap: &'a Heap<H>,
    serial: Option<Identity>,
    pages: Storage<H::HeapSlots>,
    count: usize,
    host: &'a H,
    // Release the pages before returning their credit, even on abandonment.
    memory: Reservation<'a>,
}

impl<H: HeapHost> InstancePath<'_, H> {
    /// Only a completed lookup may share a visited suffix. Dropping a
    /// pending lookup discards its partial marks with the storage debit.
    pub async fn method(
        mut self,
        target: ObjectId,
    ) -> Result<(Self, Option<(PropertyKey, Selection)>), Fault<H::Error>> {
        let selected = pin!(self.select(target, InstanceKey::Method)).await?;
        Ok((self, selected))
    }

    pub async fn delegate(&mut self) -> Result<(), Fault<H::Error>> {
        self.memory.charge_fuel(self.host, 1).await
    }

    /// The final lookup consumes the traversal.
    pub async fn prototype(
        mut self,
        target: ObjectId,
    ) -> Result<Option<(PropertyKey, Selection)>, Fault<H::Error>> {
        pin!(self.select(target, InstanceKey::Prototype)).await
    }

    async fn select(
        &mut self,
        target: ObjectId,
        name: InstanceKey,
    ) -> Result<Option<(PropertyKey, Selection)>, Fault<H::Error>> {
        let host = self.host;
        let key = match name {
            InstanceKey::Method => {
                PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::HasInstance)?)
            }
            InstanceKey::Prototype => {
                let Some(id) =
                    self.heap
                        .find(host, &mut self.memory, &b"prototype".map(u16::from))?
                else {
                    return Ok(None);
                };
                PropertyKey::String(id)
            }
        };
        let bound = matches!(key, PropertyKey::Symbol(_))
            && matches!(self.heap.kind(target)?, ObjectKind::BoundFunction { .. });
        let mut id = target;
        for _ in 0..self.heap.slot_count()? {
            self.memory.charge_fuel(host, 1).await?;
            let object = self.heap.object(id)?;
            if matches!(object.kind, ObjectKind::Proxy { .. }) {
                return Ok(Some((key, Selection::Proxy(id))));
            }
            // Targets are distinct. Mark only their prototypes, which
            // cannot repeat within an acyclic ordinary chain.
            if bound && id != target && !pin!(self.visit(id)).await? {
                return Ok(None);
            }
            if let (ObjectKind::ModuleNamespace { .. }, PropertyKey::String(name)) =
                (object.kind, key)
            {
                let mut exports = object.cell_head()?.map(NonZeroU32::get);
                while let Some(index) = exports {
                    self.memory.charge_fuel(host, 1).await?;
                    let entry = self.heap.namespace_entry(id, index)?;
                    if entry.name == name {
                        let value = self.heap.namespace_value(entry.target)?;
                        return Ok(Some((
                            key,
                            Selection::Namespace(PropertyRead::export(value)),
                        )));
                    }
                    exports = entry.next;
                }
                return Ok(Some((key, Selection::Namespace(PropertyRead::Absent))));
            }
            // Neither key is an integer index, a virtual property or a
            // mapped argument. Search the ordinary stored links.
            let mut next = object.last();
            while let Some(index) = next {
                self.memory.charge_fuel(host, 1).await?;
                let p = Property::at(self.heap.slots()?, id, index)?;
                if p.key == key
                    && let Some(Stored::Own(property)) = p.stored
                {
                    return Ok(Some((key, Selection::Own(property))));
                }
                next = p
                    .links
                    .next(key, p.key, p.previous())
                    .map_err(|_| Fault::InvalidState)?;
            }
            let Some(parent) = object.prototype.parent() else {
                return Ok(Some((key, Selection::Absent)));
            };
            id = parent;
        }
        Err(Fault::InvalidState)
    }

    // Pages form a digital search tree over the high 24 bits of each ID.
    // Allocate only for the paths visited, not for an unrelated large heap.
    async fn visit(&mut self, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        let host = self.host;
        let memory = &mut self.memory;
        let group = id.index() >> 8;
        let mut at = 0;
        let mut bits = group;
        // Only bound functions with a prototype need scratch storage.
        let walk = match self.serial {
            Some(serial) => serial,
            None => {
                let serial = H::KEY_FRAMES.0.issue().ok_or(Fault::Overflow)?;
                self.serial = Some(serial);
                serial
            }
        };
        let slots = self.pages.write()?;
        memory.check(host)?;
        while at < self.count {
            let seen = Visits::at(slots, walk, at)?;
            if seen.group == group {
                return seen.mark(id);
            }
            let edge = seen
                .children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            let Some(child) = *edge else {
                *edge = Some(NonZeroU32::new(encode(self.count)?).ok_or(Fault::InvalidState)?);
                break;
            };
            let child = offset(child.get())?;
            if child <= at || child >= self.count {
                return Err(Fault::InvalidState);
            }
            bits >>= 1;
            at = child;
        }
        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        if count > self.pages.capacity() {
            // Even minimum-only memory grants must fund geometric
            // growth so prefix copies stay linear in the number of pages.
            let capacity = self.count.checked_mul(2).ok_or(Fault::Overflow)?.max(1);
            let data =
                pin!(memory.extend_storage(host, capacity, || host.heap_slots(capacity))).await?;
            let mut pages = Storage::accepted(data, capacity);
            pin!(pages.copy_prefix_from(host, memory, &self.pages, self.count)).await?;
            self.pages = pages;
            memory.shrink(byte_size(self.count, 0)?)?;
        }
        let mut page = Visits {
            walk,
            position: self.count,
            group,
            bits: [0; 4],
            children: [None; 2],
        };
        page.mark(id)?;
        let slots = self.pages.write()?;
        memory.check(host)?;
        slots.get_mut(self.count).ok_or(Fault::Capacity)?.0 = Entry::Visits(page);
        self.count = count;
        Ok(true)
    }
}

enum InstanceKey {
    Method,
    Prototype,
}

#[derive(Clone, Copy)]
struct Visits {
    walk: Identity,
    position: usize,
    group: u32,
    bits: [u64; 4],
    children: [Option<NonZeroU32>; 2],
}

impl Visits {
    /// The buffer address and group can match an earlier walk. Admit
    /// the actual row before following an edge or consulting its marks.
    fn at<E>(slots: &mut [HeapSlot], walk: Identity, at: usize) -> Result<&mut Self, Fault<E>> {
        let Entry::Visits(page) = &mut slots.get_mut(at).ok_or(Fault::Capacity)?.0 else {
            return Err(Fault::InvalidState);
        };
        if page.walk != walk || page.position != at {
            return Err(Fault::InvalidState);
        }
        Ok(page)
    }

    fn mark<E>(&mut self, id: ObjectId) -> Result<bool, Fault<E>> {
        let word = self
            .bits
            .get_mut(offset((id.index() >> 6) & 3)?)
            .ok_or(Fault::InvalidState)?;
        let mask = 1u64 << (id.index() & 63);
        let fresh = *word & mask == 0;
        *word |= mask;
        Ok(fresh)
    }
}

/// A frame collecting property keys from guest calls. Only the next element
/// is reserved, regardless of the length reported by guest code.
#[derive(Clone, Copy, Debug)]
pub struct KeyBuilder(Keys);

impl KeyBuilder {
    pub fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let frame = heap.key_frame(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        Ok(Self(heap.activate(frame)))
    }

    /// The active key list belongs to the caller, which must release it
    /// on failure or transfer it on success.
    pub const fn keys(self) -> Keys {
        let mut keys = self.0;
        keys.rewind();
        keys
    }

    /// Only the latest builder can hand off an unfinished list. An
    /// older copied getter names the same frame but has lost its turn.
    pub fn current<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.check_release(heap, budget)?;
        if self.0.next != heap.work.used {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub async fn push<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.current(heap, budget)?;
        heap.check_value(key.value())?;
        let used = self.0.next.checked_add(1).ok_or(Fault::Overflow)?;
        let mut guard = budget.reserve(host, live::MemoryBytes, 0)?;
        let mut replacement = pin!(heap.work.grow(host, &mut guard, used)).await?;
        let dest = replacement.as_mut().unwrap_or(&mut heap.work.slots);
        let slot = dest.write()?.get_mut(self.0.next).ok_or(Fault::Capacity)?;
        guard.charge_fuel(host, 1).await?;
        slot.0 = Entry::Pending(FrameKey::new(self.0.frame, self.0.next, key), None);
        heap.work.replace(guard, replacement, used)?;
        self.0.next = used;
        Ok(())
    }
}

/// Frame-local ordered keys. Only the innermost live frame can be read
/// or released. The serial prevents access through an expired copy.
#[derive(Clone, Copy, Debug)]
pub struct Keys {
    frame: KeyFrame,
    next: usize,
}

impl Keys {
    /// Progress may change during the current step. The returned cursor
    /// must retain the exact release boundary of the original list.
    pub fn handoff<H>(&self, next: &Self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        next.check(heap)
    }

    pub fn check<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.active(heap).map(|_| ())
    }

    /// A continuation can outlive the original borrows of both owners.
    pub fn check_account<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.active(heap)?.account.check(budget)
    }

    /// A rollback batch may read a live list but cannot assume its cleanup.
    pub fn check_release<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.releasable(heap, budget).map(|_| ())
    }

    fn releasable<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<Funding, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let active = self.active(heap)?;
        active.account.check(budget)?;
        if heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(active)
    }

    fn active<H>(&self, heap: &Heap<H>) -> Result<Funding, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(
            active @ Funding {
                active: Some(stamp),
                ..
            },
        ) = heap.funding
        else {
            return Err(Fault::InvalidState);
        };
        if !self.frame.serial.matches(&H::KEY_FRAMES.0, stamp) || self.next > heap.work.used {
            return Err(Fault::InvalidState);
        }
        Ok(active)
    }

    /// Settle the previous property's work before advancing the cursor.
    pub async fn next_funded<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        budget.enter(host).await?;
        self.next(host, budget, heap)
    }

    /// The caller must re-read the descriptor after every guest effect.
    pub fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if self.next == heap.work.used {
            return Ok(None);
        }
        let slot = heap
            .work
            .slots
            .read()?
            .get(self.next)
            .ok_or(Fault::Capacity)?;
        let (Entry::Pending(key, _) | Entry::Indexed { key, .. }) = slot.0 else {
            return Err(Fault::InvalidState);
        };
        let key = key.resolve(self.frame, self.next)?;
        budget.check(host)?;
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Some(key))
    }

    // The ordered scratch slots also form a digital search tree. The low
    // bit distinguishes strings and symbols; the rest are the interned ID.
    // A lookup needs at most one node per bit plus the final leaf.
    fn index_key<E>(
        owner: KeyIndex,
        slots: &mut [HeapSlot],
        key: PropertyKey,
    ) -> Result<bool, Fault<E>> {
        if slots.is_empty() {
            return Ok(false);
        }
        let mut bits = match key {
            PropertyKey::String(id) => u64::from(id.index()) << 1,
            PropertyKey::Symbol(id) => (u64::from(id.index()) << 1) | 1,
        };
        let mut at = 0;
        for _ in 0..=u32::BITS + 1 {
            let entry = &mut slots.get_mut(at).ok_or(Fault::Capacity)?.0;
            let branch = usize::from(bits & 1 != 0);
            bits >>= 1;
            match (owner, entry) {
                (
                    KeyIndex::Frame(frame, insert),
                    Entry::Indexed {
                        key: stored,
                        children,
                        matched,
                    },
                ) => {
                    let index = frame.start.checked_add(at).ok_or(Fault::Overflow)?;
                    if stored.resolve(frame, index)? == key {
                        *matched = true;
                        return Ok(true);
                    }
                    let link = children.get_mut(branch).ok_or(Fault::InvalidState)?;
                    let Some(next) = *link else {
                        *link = insert;
                        return Ok(false);
                    };
                    at = next.get();
                }
                (KeyIndex::Joint(start, heap, child), Entry::JointItem(item, children, place)) => {
                    let index = start.checked_add(at).ok_or(Fault::Overflow)?;
                    place.check(encode(index)?, Some(heap))?;
                    if item.key.ok_or(Fault::InvalidState)? == key {
                        return Ok(true);
                    }
                    // Captures are in the heap's u32 slot space. Narrow
                    // relative links keep their heap authority inline.
                    let link = children.get_mut(branch).ok_or(Fault::InvalidState)?;
                    let Some(next) = *link else {
                        *link = Some(child);
                        return Ok(false);
                    };
                    at = offset(next.get())?;
                }
                _ => return Err(Fault::InvalidState),
            }
        }
        Err(Fault::InvalidState)
    }

    /// Index a complete trap result without changing its order or
    /// reserving a second workspace. A staged descriptor is not a key list.
    pub async fn index<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<usize>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        let len = heap
            .work
            .used
            .checked_sub(self.frame.start)
            .ok_or(Fault::InvalidState)?;
        if len == 0 {
            return Ok(Some(0));
        }
        // Keep one exclusive view while building the trie. A later
        // provider view must not replace a partially linked parent.
        let rows = heap
            .work
            .slots
            .write()?
            .get_mut(self.frame.start..heap.work.used)
            .ok_or(Fault::Capacity)?;
        for at in 0..len {
            budget.charge_fuel(host, 1).await?;
            let slot = rows.get_mut(at).ok_or(Fault::Capacity)?;
            let (Entry::Pending(key, None) | Entry::Indexed { key, .. }) = slot.0 else {
                return Err(Fault::InvalidState);
            };
            let index = self.frame.start.checked_add(at).ok_or(Fault::Overflow)?;
            let name = key.resolve(self.frame, index)?;
            slot.0 = Entry::Indexed {
                key,
                children: [None; 2],
                matched: false,
            };
            if let Some(child) = NonZeroUsize::new(at)
                && Self::index_key(KeyIndex::Frame(self.frame, Some(child)), rows, name)?
            {
                return Ok(None);
            }
        }
        Ok(Some(len))
    }

    /// Mark a target key, leaving any extras in their original trap order.
    pub fn match_key<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let rows = heap
            .work
            .slots
            .write()?
            .get_mut(self.frame.start..heap.work.used)
            .ok_or(Fault::Capacity)?;
        Self::index_key(KeyIndex::Frame(self.frame, None), rows, key)
    }

    pub async fn first_unmatched<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        for at in self.frame.start..heap.work.used {
            budget.charge_fuel(host, 1).await?;
            let slot = heap.work.slots.read()?.get(at).ok_or(Fault::Capacity)?;
            let Entry::Indexed { key, matched, .. } = slot.0 else {
                return Err(Fault::InvalidState);
            };
            let key = key.resolve(self.frame, at)?;
            if !matched {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    /// Preserve a converted partial descriptor before any definition.
    pub fn stage<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        update: Partial,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.select(host, budget, heap, SelectedProperty::Include(update))
    }

    /// Commit an omission explicitly. A stale unvisited row is never a skip.
    pub fn skip<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.select(host, budget, heap, SelectedProperty::Skip)
    }

    fn select<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        update: SelectedProperty,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check_account(heap, budget)?;
        if self.next == self.frame.start || heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let index = self.next.checked_sub(1).ok_or(Fault::InvalidState)?;
        let slot = heap
            .work
            .slots
            .write()?
            .get_mut(index)
            .ok_or(Fault::Capacity)?;
        let Entry::Pending(key, pending) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        key.resolve(self.frame, index)?;
        if pending.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        *pending = Some(update);
        Ok(())
    }

    pub const fn rewind(&mut self) {
        self.next = self.frame.start;
    }

    /// Skipped properties have no staged descriptor.
    pub fn staged<H>(&self, heap: &Heap<H>) -> Result<Option<Partial>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.previous(heap)?.1 {
            Some(SelectedProperty::Include(update)) => Ok(Some(update)),
            Some(SelectedProperty::Skip) => Ok(None),
            None => Err(Fault::InvalidState),
        }
    }

    /// Resolve the original property after its attributes trap returns.
    pub fn current_key<H>(&self, heap: &Heap<H>) -> Result<PropertyKey, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.previous(heap).map(|(key, _)| key)
    }

    fn previous<H>(
        &self,
        heap: &Heap<H>,
    ) -> Result<(PropertyKey, Option<SelectedProperty>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        if self.next == self.frame.start {
            return Err(Fault::InvalidState);
        }
        let index = self.next.checked_sub(1).ok_or(Fault::InvalidState)?;
        let slot = heap.work.slots.read()?.get(index).ok_or(Fault::Capacity)?;
        let Entry::Pending(key, pending) = slot.0 else {
            return Err(Fault::InvalidState);
        };
        Ok((key.resolve(self.frame, index)?, pending))
    }

    /// Also works after budget termination. The last release frees the
    /// complete buffer, including any former nested frame's spare capacity.
    pub fn release<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let active = self.releasable(heap, budget)?;
        let mut retired = Storage::empty();
        if self.frame.start == 0 {
            budget.release(live::MemoryBytes, byte_size(heap.work.slots.capacity(), 0)?)?;
            core::mem::swap(&mut heap.work.slots, &mut retired);
        }
        heap.work.used = self.frame.start;
        heap.funding = Some(Funding {
            account: active.account,
            active: self.frame.parent,
        });
        heap.forget_empty_payer();
        drop(retired);
        Ok(())
    }
}

/// The host can keep a copy of the first own-key request. Claim only
/// a frame identity until the trap returns a list to capture.
#[derive(Clone, Copy, Debug)]
pub struct KeyInquiry(KeyFrame);

impl KeyInquiry {
    pub fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        let frame = heap.key_frame(budget)?;
        Ok(Self(heap.activate(frame).frame))
    }

    const fn cursor(self) -> Keys {
        Keys {
            frame: self.0,
            next: self.0.start,
        }
    }

    pub fn check<H>(self, budget: &Budget, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.cursor().check_release(heap, budget)
    }

    pub fn release<H>(self, budget: &Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut funding = self.cursor().releasable(heap, budget)?;
        funding.active = self.0.parent;
        heap.funding = Some(funding);
        heap.forget_empty_payer();
        Ok(())
    }
}

/// A copied guest reply can release only its own turn. The scratch
/// rows keep their original identity through every handoff.
#[derive(Clone, Copy)]
pub struct KeyReply {
    turn: Handoff,
    start: usize,
    parent: Option<Stamp>,
    next: usize,
}

impl KeyReply {
    pub fn suspend<H>(
        keys: Keys,
        budget: &Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut funding = keys.releasable(heap, budget)?;
        let turn = Handoff::new(keys.frame.serial).ok_or(Fault::Overflow)?;
        funding.active = Some(turn.current().stamp());
        heap.funding = Some(funding);
        Ok(Self {
            turn,
            start: keys.frame.start,
            parent: keys.frame.parent,
            next: keys.next,
        })
    }

    const fn cursor(self, serial: Identity) -> Keys {
        Keys {
            frame: KeyFrame {
                start: self.start,
                serial,
                parent: self.parent,
            },
            next: self.next,
        }
    }

    pub fn check<H>(self, budget: &Budget, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.cursor(self.turn.current()).check_release(heap, budget)
    }

    pub fn resume<H>(self, budget: &Budget, heap: &mut Heap<H>) -> Result<Keys, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut funding = self.cursor(self.turn.current()).releasable(heap, budget)?;
        let origin = self.turn.origin();
        funding.active = Some(origin.stamp());
        heap.funding = Some(funding);
        Ok(self.cursor(origin))
    }
}

impl core::fmt::Debug for KeyReply {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("KeyReply { .. }")
    }
}

/// An unfinished list must preserve its exact append position. A
/// rewound or partially read cursor cannot become a builder on resume.
#[derive(Clone, Copy, Debug)]
pub struct BuilderReply(KeyReply);

impl BuilderReply {
    pub fn suspend<H>(
        builder: KeyBuilder,
        budget: &Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        builder.current(heap, budget)?;
        KeyReply::suspend(builder.0, budget, heap).map(Self)
    }

    pub const fn reply(self) -> KeyReply {
        self.0
    }

    pub fn resume<H>(
        self,
        budget: &Budget,
        heap: &mut Heap<H>,
    ) -> Result<KeyBuilder, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.resume(budget, heap).map(KeyBuilder)
    }
}

/// Process-local frame numbers. The issuer address distinguishes independent
/// counters. No number is reused or included in guest data or snapshots.
pub struct KeyFrames(Issuer);

impl KeyFrames {
    pub const fn new() -> Self {
        Self(Issuer::new())
    }
}

impl Default for KeyFrames {
    fn default() -> Self {
        Self::new()
    }
}

/// Reservation of the next serial, consumed by frame publication.
struct PendingFrame(Account, KeyFrame);

/// The heap cannot be replaced while a service can issue its handles.
pub struct FundedHeap<'a, H: HeapHost> {
    heap: &'a Heap<H>,
    account: Account,
}

impl<'a, H: HeapHost> FundedHeap<'a, H> {
    pub const fn heap(&self) -> &'a Heap<H> {
        self.heap
    }

    pub const fn account(&self) -> Account {
        self.account
    }

    /// Only the heap payer can retire or transfer a live cleanup list.
    fn owned_stack(&self, receiver: ObjectId) -> Result<OwnedStack, Fault<H::Error>> {
        let stack = self
            .heap
            .disposable_stack(receiver)?
            .filter(|stack| stack.owner() == Some(receiver))
            .ok_or(Fault::InvalidState)?;
        Ok(OwnedStack { stack, receiver })
    }
}

/// The object graph and nested lists have a single payer. Keeping the
/// active list here leaves copied VM continuations unchanged.
#[derive(Clone, Copy)]
struct Funding {
    account: Account,
    active: Option<Stamp>,
}

/// A list's release boundary is independent of its current position.
#[derive(Clone, Copy)]
struct KeyFrame {
    start: usize,
    serial: Identity,
    parent: Option<Stamp>,
}

impl core::fmt::Debug for KeyFrame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("KeyFrame { .. }")
    }
}

/// Once ordered, a scratch key is immutable for the life of its frame.
/// Host storage may move between guest effects. Check the actual row
/// before reading its key, staging a descriptor or marking a tree node.
#[derive(Clone, Copy)]
struct FrameKey<K = PropertyKey> {
    frame: Identity,
    index: usize,
    key: K,
}

impl<K> FrameKey<K> {
    const fn new(frame: KeyFrame, index: usize, key: K) -> Self {
        Self {
            frame: frame.serial,
            index,
            key,
        }
    }

    fn resolve<E>(self, frame: KeyFrame, index: usize) -> Result<K, Fault<E>> {
        if self.frame != frame.serial || self.index != index {
            return Err(Fault::InvalidState);
        }
        Ok(self.key)
    }
}

#[derive(Clone, Copy)]
enum KeyIndex {
    Frame(KeyFrame, Option<NonZeroUsize>),
    Joint(usize, HeapIdentity, NonZeroU32),
}

/// Integer-indexed objects cannot store array indices as ordinary
/// properties. Their other strings and symbols appear in creation order.
/// Walk the newest-first chain once and fill each disjoint range backwards.
pub struct ViewKeys<'buffers> {
    // Keep the table borrowed while these ranges use its measured length.
    buffers: core::marker::PhantomData<&'buffers ()>,
    owner: HeapIdentity,
    stored: StoredViewKeys,
    indices: Range<u32>,
    names: Range<u32>,
    symbols: Range<u32>,
}

impl ViewKeys<'_> {
    /// No guest code may run between sizing and filling the private array.
    pub async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<(ArrayIndex, PropertyKey)>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Reject foreign or compacted tables before consuming any position.
        if heap.cursor_owner != Some(self.owner) {
            return Err(Fault::InvalidState);
        }
        heap.check_payer(budget)?;
        if !self.indices.is_empty() {
            let index = ArrayIndex::new(self.indices.start).ok_or(Fault::InvalidState)?;
            budget.charge_fuel(host, 1).await?;
            let name = heap.intern_index(host, budget, index.get())?;
            self.indices.start = index.required_length();
            return Ok(Some((index, PropertyKey::String(name))));
        }
        let Some(key) = pin!(self.stored.next(host, budget, heap)).await? else {
            return if self.names.is_empty() && self.symbols.is_empty() {
                Ok(None)
            } else {
                Err(Fault::InvalidState)
            };
        };
        let index = match key {
            PropertyKey::String(_) => self.names.next_back(),
            PropertyKey::Symbol(_) => self.symbols.next_back(),
        }
        .and_then(ArrayIndex::new)
        .ok_or(Fault::InvalidState)?;
        Ok(Some((index, key)))
    }
}

#[derive(Clone, Copy)]
struct StoredViewKeys {
    id: ObjectId,
    next: Option<u32>,
}

impl StoredViewKeys {
    async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(index) = self.next {
            budget.charge_fuel(host, 1).await?;
            let Entry::Property(property) = heap.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            self.next = property.previous_for(self.id, index)?;
            if property.stored.is_some() {
                return Ok(Some(property.key));
            }
        }
        Ok(None)
    }
}

/// Cursor over own keys in ECMAScript order. The cursor contains no
/// borrowed data or hidden storage and only applies to its original heap.
#[derive(Clone, Copy)]
pub struct OwnKeys<'scope> {
    batch: core::marker::PhantomData<&'scope ()>,
    owner: HeapIdentity,
    order: KeyOrder,
}

impl OwnKeys<'_> {
    const fn new(owner: HeapIdentity, order: KeyOrder) -> Self {
        Self {
            owner,
            order,
            batch: core::marker::PhantomData,
        }
    }

    fn check<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.cursor_owner != Some(self.owner) {
            return Err(Fault::InvalidState);
        }
        heap.check_payer(budget)
    }

    /// A single ordered key can require examining the whole property
    /// chain. Keep the candidate and remaining prefix across fuel waits.
    pub async fn next_funded<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap, budget)?;
        budget.charge_fuel(host, 1).await?;
        let mut best = None;
        if self.order.exports.is_none() && self.order.unit == self.order.units {
            let mut next = self.order.head;
            while let Some(index) = next {
                budget.charge_fuel(host, 1).await?;
                next = self.order.candidate(heap, index, None, &mut best)?;
            }
        }
        self.order.emit(host, budget, heap, best)
    }

    /// A virtual key that is not interned needs one spare slot and at
    /// most ten UTF-16 units. On failure the cursor does not advance.
    pub fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap, budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let best = if self.order.exports.is_none() && self.order.unit == self.order.units {
            self.order.stored(host, budget, heap, None)?
        } else {
            None
        };
        self.order.emit(host, budget, heap, best)
    }
}

#[derive(Clone, Copy)]
struct KeyOrder {
    id: ObjectId,
    exports: Option<u32>,
    head: Option<u32>,
    after: Option<Rank>,
    virtual_length: bool,
    unit: u32,
    units: u32,
}

impl KeyOrder {
    fn virtual_count<E>(&self) -> Result<usize, Fault<E>> {
        offset(self.units)?
            .checked_add(usize::from(self.virtual_length))
            .ok_or(Fault::Overflow)
    }

    fn count_one<H>(&mut self, heap: &Heap<H>, count: &mut usize) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(index) = self.exports {
            self.exports = heap.namespace_entry(self.id, index)?.next;
        } else {
            let index = self.head.ok_or(Fault::InvalidState)?;
            let Entry::Property(property) = heap.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            self.head = property.previous_for(self.id, index)?;
            if property.stored.is_none() {
                return Ok(());
            }
        }
        *count = count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn emit<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        best: Option<(Rank, PropertyKey)>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(index) = self.exports {
            let entry = heap.namespace_entry(self.id, index)?;
            budget.check(host)?;
            self.exports = entry.next;
            return Ok(Some(PropertyKey::String(entry.name)));
        }
        if self.unit < self.units {
            let next = self.unit.checked_add(1).ok_or(Fault::Overflow)?;
            let id = if let Some(id) = heap.find_index(host, budget, self.unit)? {
                id
            } else {
                heap.intern_index(host, budget, self.unit)?
            };
            self.unit = next;
            return Ok(Some(PropertyKey::String(id)));
        }
        // Array and String length was created before any user property.
        if self.virtual_length && !matches!(best, Some((Rank::Index(_), _))) {
            let id = if let Some(id) = heap.find(host, budget, LENGTH)? {
                id
            } else {
                heap.intern(host, budget, LENGTH)?
            };
            self.virtual_length = false;
            return Ok(Some(PropertyKey::String(id)));
        }
        if let Some((rank, key)) = best {
            self.after = Some(rank);
            Ok(Some(key))
        } else {
            self.head = None;
            Ok(None)
        }
    }

    /// The nearest live *stored* array index in the requested direction.
    /// Virtual string units, typed indices and exports are excluded.
    fn stored_index<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        bound: IndexBound,
    ) -> Result<Option<u32>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if let Some((Rank::Index(index), _)) = self.stored(host, budget, heap, Some(bound))? {
            Ok(Some(index.get()))
        } else {
            Ok(None)
        }
    }

    fn stored<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        bound: Option<IndexBound>,
    ) -> Result<Option<(Rank, PropertyKey)>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut best: Option<(Rank, PropertyKey)> = None;
        let mut next = self.head;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            next = self.candidate(heap, index, bound, &mut best)?;
        }
        Ok(best)
    }

    fn candidate<H>(
        &self,
        heap: &Heap<H>,
        index: u32,
        bound: Option<IndexBound>,
        best: &mut Option<(Rank, PropertyKey)>,
    ) -> Result<Option<u32>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Entry::Property(p) = heap.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        let next = p.previous_for(self.id, index)?;
        if p.stored.is_none() {
            return Ok(next);
        }
        let rank = match p.key {
            PropertyKey::String(name) => {
                if let Some(n) = array_index(heap.string(name)?) {
                    Rank::Index(n)
                } else {
                    Rank::Name(index)
                }
            }
            PropertyKey::Symbol(_) => Rank::Symbol(index),
        };
        let eligible = match bound {
            None => self.after.is_none_or(|after| rank > after),
            Some(IndexBound::From(start)) => matches!(rank, Rank::Index(n) if n.get() >= start),
            Some(IndexBound::Before(end)) => matches!(rank, Rank::Index(n) if n.get() < end),
        };
        if eligible
            && best.is_none_or(|(prior, _)| match bound {
                Some(IndexBound::Before(_)) => rank > prior,
                None | Some(IndexBound::From(_)) => rank < prior,
            })
        {
            *best = Some((rank, p.key));
        }

        Ok(next)
    }
}

/// Forward traversal includes the lower bound. Reverse traversal
/// excludes the upper bound, which may be the maximum Array length.
#[derive(Clone, Copy)]
pub enum IndexBound {
    From(u32),
    Before(u32),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Rank {
    Index(ArrayIndex),
    Length,
    Name(u32),
    Symbol(u32),
}

/// A view limited to published strings. Lone surrogates round-trip unchanged.
#[derive(Clone, Copy)]
pub struct Strings<'a> {
    owner: Option<&'a HeapIdentity>,
    slots: &'a [HeapSlot],
    units: &'a [u16],
    last: Option<StringRoot>,
    roots: StringRoots,
}

impl<'a> Strings<'a> {
    /// The host supplies a new view on each borrow. Ranges and their
    /// syntax caches belong to one interned identity even after restore.
    #[inline]
    fn entry(self, id: StringId) -> Option<&'a Entry> {
        Self::entry_in(self.slots, id)
    }

    #[inline]
    fn entry_in(slots: &[HeapSlot], id: StringId) -> Option<&Entry> {
        let entry = &slots.get(usize::try_from(id.index()).ok()?)?.0;
        (matches!(entry, Entry::String { slot, .. } if *slot == id.index())
            || matches!(entry, Entry::Unindexed(pending) if pending.id == id))
        .then_some(entry)
    }

    pub fn get(self, id: StringId) -> Option<&'a [u16]> {
        Self::get_in(self.slots, self.units, id)
    }

    fn get_in(slots: &[HeapSlot], units: &'a [u16], id: StringId) -> Option<&'a [u16]> {
        if id.index() >= jillclimb_string_unit::BASE {
            return jillclimb_string_unit::get(id);
        }
        let (Entry::String { start, end, .. } | Entry::Unindexed(PendingString { start, end, .. })) =
            *Self::entry_in(slots, id)?
        else {
            return None;
        };
        units.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    }

    pub fn raw_json(self, id: StringId) -> Option<RawJsonId> {
        if id.index() >= jillclimb_string_unit::BASE {
            // Immediate strings have no slot. A single unit can
            // spell a JSON primitive only when it is a decimal digit.
            let &[unit] = jillclimb_string_unit::get(id)? else {
                return None;
            };
            if !u8::try_from(unit).ok()?.is_ascii_digit() {
                return None;
            }
        } else {
            let Entry::String { validated, .. } = self.entry(id)? else {
                return None;
            };
            validated.raw_json?;
        }
        Some(RawJsonId(id))
    }

    /// Reuse an exact operand from this checked view without claiming heap
    /// space. Clones must traverse the same immutable UTF-16 code units.
    pub fn find_iter(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        text: impl ExactSizeIterator<Item = u16> + Clone,
    ) -> Result<Option<StringId>, Fault<Infallible>> {
        budget.poll(cancel).map_err(Stop::fault)?;
        let hit = self.find_iter_with(text, |n| {
            budget.spend(cancel, Resource::Fuel, n).map_err(Stop::fault)
        })?;
        budget.poll(cancel).map_err(Stop::fault)?;
        Ok(hit)
    }

    /// Restoring interned names must observe cancellation without charging
    /// another execution's fuel for the traversal.
    pub fn find_restored<H>(
        self,
        text: impl ExactSizeIterator<Item = u16> + Clone,
        work: &mut Traversal<'_, H>,
    ) -> Result<Option<StringId>, Fault<Infallible>>
    where
        H: Host,
    {
        self.find_iter_with(text, |_| work.check().map_err(Stop::fault))
    }

    fn find_iter_with(
        self,
        mut text: impl ExactSizeIterator<Item = u16> + Clone,
        mut work: impl FnMut(usize) -> Result<(), Fault<Infallible>>,
    ) -> Result<Option<StringId>, Fault<Infallible>> {
        let len = declared_units(&text)?;
        let hit = if len == 1 {
            work(1)?;
            let unit = text.next().ok_or(Fault::InvalidState)?;
            if text.next().is_some() {
                return Err(Fault::InvalidState);
            }
            Some(jillclimb_string_unit::id(unit))
        } else if self.last.is_some() && len <= self.units.len() {
            Index::find_iter(&text, self.roots, |id| self.indexed(id), work)?
        } else {
            None
        };
        Ok(hit)
    }

    fn indexed(self, id: StringId) -> SearchRow<'a> {
        let Ok(at) = usize::try_from(id.index()) else {
            return SearchRow::Invalid;
        };
        let Some(slot) = self.slots.get(at) else {
            return SearchRow::Missing;
        };
        let Entry::String { index, .. } = &slot.0 else {
            // A later allocation may reuse a rolled-back child's position.
            // Check the new occupant in this loan before ignoring the link.
            if matches!(slot.0, Entry::Empty) {
                return SearchRow::Invalid;
            }
            let owner = self.owner.copied();
            let checked = if let Entry::VacantRoot(vacancy) = slot.0 {
                vacancy.check(owner, id.index())
            } else {
                slot.check_index::<Infallible>(id.index(), owner)
            };
            return if checked.is_ok() {
                SearchRow::Missing
            } else {
                SearchRow::Invalid
            };
        };
        self.get(id)
            .map_or(SearchRow::Invalid, |text| SearchRow::String(index, text))
    }

    /// A shared extension must follow the latest string at the unit cursor.
    pub fn can_extend(self, id: StringId) -> bool {
        self.prefix(id).is_some()
    }

    // No host failures can occur on the checked, borrowed view.
    fn global_name(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        realm: RealmId,
        fallback: usize,
        mut matches: impl FnMut(&mut Budget, &[u16]) -> Result<bool, Stop>,
    ) -> Result<Option<StringId>, Fault<Infallible>> {
        let root = root_index(realm, Intrinsic::Global)?;
        let Some(HeapSlot(Entry::Root(index))) = self.slots.get(root) else {
            // A bare primary heap can hold strings without installed roots.
            if realm == RealmId::PRIMARY {
                return Ok(None);
            }
            return Err(Fault::InvalidState);
        };
        let owner = ObjectId::new(*index);
        let Some(HeapSlot(Entry::Object(object))) = self.slots.get(offset(*index)?) else {
            return Err(Fault::InvalidState);
        };
        if object.id != owner
            || object.realm != realm
            || object.prototype.flags().role != ObjectRole::Original(Intrinsic::Global)
            || !matches!(object.kind, ObjectKind::Ordinary)
        {
            return Err(Fault::InvalidState);
        }
        let mut next = object.last();
        while let Some(index) = next {
            if budget.used(Resource::Fuel) >= fallback {
                break;
            }
            budget
                .spend(signal, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let property = Property::at(self.slots, owner, index)?;
            if property.stored.is_some()
                && let PropertyKey::String(id) = property.key
                && matches(budget, self.get(id).ok_or(Fault::InvalidState)?).map_err(Stop::fault)?
            {
                return Ok(Some(id));
            }
            next = property.previous();
        }
        Ok(None)
    }

    fn prefix(self, id: StringId) -> Option<Prefix<'a>> {
        if self.last.map(StringRoot::id) != Some(id) {
            return None;
        }
        let head = self.stored(id)?;
        if head.start.checked_add(head.units.len())? != self.units.len() {
            return None;
        }
        Some(head)
    }

    fn stored(self, id: StringId) -> Option<Prefix<'a>> {
        let Entry::String {
            start, end, index, ..
        } = self.entry(id)?
        else {
            return None;
        };
        let start = usize::try_from(*start).ok()?;
        let end = usize::try_from(*end).ok()?;
        if start >= end {
            return None;
        }
        Some(Prefix {
            start,
            index,
            units: self.units.get(start..end)?,
        })
    }

    async fn placement_funded<H>(
        self,
        host: &H,
        budget: &mut Budget,
        text: &[u16],
    ) -> Result<Placement, Fault<H::Error>>
    where
        H: Host,
    {
        if let [unit] = text {
            return Ok(Placement::Existing(jillclimb_string_unit::id(*unit)));
        }
        pin!(Index::search_funded(host, budget, text, self.roots, |id| {
            self.indexed(id)
        }))
        .await
    }

    // Reading or interning a key searches the same checked view.
    fn placement(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        prefix: Option<Prefix<'_>>,
        units: &[u16],
    ) -> Result<Placement, Fault<Infallible>> {
        self.find_by::<Infallible, _>(prefix, units, |n| {
            budget.spend(cancel, Resource::Fuel, n).map_err(Stop::fault)
        })
    }

    fn find_snapshot<H>(
        self,
        prefix: Option<Prefix<'_>>,
        text: &[u16],
        work: &mut Traversal<'_, H>,
    ) -> Result<Placement, Fault<Infallible>>
    where
        H: Host,
    {
        self.find_by::<Infallible, _>(prefix, text, |_| work.check().map_err(Stop::fault))
    }

    fn find_by<E, F>(
        self,
        prefix: Option<Prefix<'_>>,
        units: &[u16],
        work: impl FnMut(usize) -> Result<(), F>,
    ) -> Result<Placement, F>
    where
        F: From<Fault<E>>,
    {
        if prefix.is_none()
            && let [unit] = units
        {
            return Ok(Placement::Existing(jillclimb_string_unit::id(*unit)));
        }
        Index::search(
            prefix.map(|p| (p.index, p.units)),
            units,
            self.roots,
            |id| self.indexed(id),
            work,
        )
    }
}

#[derive(Clone, Copy)]
struct Prefix<'a> {
    start: usize,
    index: &'a Index,
    units: &'a [u16],
}

/// Sequential, write-only access to the unpublished units of one string.
pub struct UnitWriter<'a>(&'a mut [u16]);

impl<'a> UnitWriter<'a> {
    /// Lend a write-only cursor that supports in-place composition.
    pub const fn points(&mut self) -> PointWriter<'_, 'a> {
        PointWriter::new(&mut self.0)
    }

    pub const fn remaining(&self) -> usize {
        self.0.len()
    }

    pub fn push(&mut self, unit: u16) -> Result<(), Fault<Infallible>> {
        *self.0.split_off_first_mut().ok_or(Fault::Capacity)? = unit;
        Ok(())
    }

    /// A failed copy leaves the cursor untouched, even if a fuel stop
    /// interrupted the copy. A producer cannot publish those partial writes.
    pub fn copy<E>(
        &mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<(), Fault<E>> {
        copy(cancel, budget, units, self.0)?;
        self.0.split_off_mut(..units.len()).ok_or(Fault::Capacity)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Suffix {
    /// Caller-supplied writers can read the entire reservation.
    Scratch(Option<StringId>),
    /// Internal copies and write-only producers initialize every returned unit.
    Copy,
    /// Generate a suffix after a nonempty stored prefix.
    Append(StringId),
}

/// A code point or completion at a specific live UTF-16 position.
/// Checked by `//tests/suites/heap:declaration_clients`.
#[must_use]
pub struct StringStep {
    owner: HeapIdentity,
    iterator: ObjectId,
    string: StringId,
    index: usize,
    point: Option<CodePoint>,
}

impl StringStep {
    pub const fn iterator(&self) -> ObjectId {
        self.iterator
    }

    pub const fn point(&self) -> Option<CodePoint> {
        self.point
    }

    fn advance<E>(self, CursorSlot(cursor): CursorSlot<'_>) -> Result<(), Fault<E>> {
        let ObjectKind::StringIterator { string, index } = cursor else {
            return Err(Fault::InvalidState);
        };
        if *string != self.string || *index != self.index {
            return Err(Fault::InvalidState);
        }
        *index = index
            .checked_add(self.point.map_or(0, CodePoint::width))
            .ok_or(Fault::Overflow)?;
        Ok(())
    }
}

/// A single metered boundary transition. Observing the slice does not
/// grant the right to install its end on another iterator.
#[must_use]
pub struct SegmentStep {
    owner: HeapIdentity,
    iterator: ObjectId,
    segments: ObjectId,
    input: StringId,
    segment: Segment,
}

impl SegmentStep {
    pub const fn data(&self) -> (StringId, Segment) {
        (self.input, self.segment)
    }

    fn advance<E>(self, CursorSlot(cursor): CursorSlot<'_>) -> Result<(), Fault<E>> {
        let ObjectKind::SegmentIterator { segments, index } = cursor else {
            return Err(Fault::InvalidState);
        };
        if *segments != self.segments || *index != self.segment.start() {
            return Err(Fault::InvalidState);
        }
        *index = self.segment.end();
        Ok(())
    }
}

/// Property setup is confined to the unpublished function. Commit consumes
/// the edit and cannot name a different heap, formatter or callable.
/// Checked by `//tests/suites/heap:declaration_clients`.
#[must_use]
pub struct FormatBinding<'a, H: HeapHost> {
    batch: Batch<'a, H>,
    host: &'a H,
    budget: &'a mut Budget,
    formatter: ObjectId,
    original: ObjectKind,
    function: ObjectId,
}

impl<H: HeapHost> FormatBinding<'_, H> {
    pub const fn length(&self) -> f64 {
        if matches!(self.original, ObjectKind::Collator { .. }) {
            2.0
        } else {
            1.0
        }
    }

    pub fn intern_str(&mut self, name: &str) -> Result<StringId, Fault<H::Error>> {
        self.batch.intern_str(self.host, self.budget, name)
    }

    pub fn define(&mut self, name: &str, descriptor: Descriptor) -> Result<(), Fault<H::Error>> {
        let key = PropertyKey::String(self.intern_str(name)?);
        if !self.batch.define(
            self.host,
            self.budget,
            self.function,
            key,
            descriptor.into(),
        )? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub fn commit(self) -> Result<ObjectId, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let a = offset(self.formatter.index())?;
        let b = offset(self.function.index())?;
        self.batch.heap.writable_from(a, self.batch.floor)?;
        self.batch.heap.writable(b)?;
        let [owner, callable] = self
            .batch
            .heap
            .available_slots()?
            .get_disjoint_mut([a, b])
            .map_err(|_| Fault::Capacity)?;
        let owner = owner.object_mut(self.formatter)?;
        let callable = callable.object_mut(self.function)?;
        if owner.kind != self.original || callable.kind != ObjectKind::Ordinary {
            return Err(Fault::InvalidState);
        }
        let (ObjectKind::DateTimeFormat { bound, .. }
        | ObjectKind::NumberFormat { bound, .. }
        | ObjectKind::Collator { bound, .. }) = &mut owner.kind
        else {
            return Err(Fault::InvalidState);
        };
        if bound.is_some() {
            return Err(Fault::InvalidState);
        }
        self.budget.check(self.host)?;
        *bound = Some(self.function);
        callable.kind = ObjectKind::FormatFunction(self.formatter);
        self.batch.commit();
        Ok(self.function)
    }
}

/// The ordinary shell is private until the attributes match its brand.
#[must_use]
pub struct ArgumentsBuilder<'a, 'task, H: HeapHost> {
    batch: Batch<'a, H>,
    host: &'task H,
    budget: &'task mut Budget,
    object: ObjectId,
    count: u32,
}

impl<'a, H: HeapHost> ArgumentsBuilder<'a, '_, H> {
    pub async fn push(&mut self, value: Value) -> Result<(), Fault<H::Error>> {
        let host = self.host;
        let budget = &mut *self.budget;
        pin!(budget.enter(host)).await?;
        let next = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        let key = PropertyKey::String(self.batch.intern_index(host, budget, self.count)?);
        if !self.batch.define(
            host,
            budget,
            self.object,
            key,
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
        self.count = next;
        Ok(())
    }

    /// ECMA-262 §10.4.4. An unmapped object's callee must permanently
    /// invoke its realm's thrower. Return the transaction for parameter
    /// linking so that failures there can still discard the entire suffix.
    pub fn finish(
        self,
        callee: Option<ObjectId>,
    ) -> Result<(Batch<'a, H>, ObjectId), Fault<H::Error>> {
        let Self {
            batch: mut heap,
            host,
            budget,
            object,
            count,
        } = self;
        let mapped = callee.is_some();
        let data = |value| Descriptor {
            enumerable: false,
            ..Descriptor::data(value)
        };
        let length = heap.intern_str(host, budget, "length")?;
        let name = heap.intern_str(host, budget, "callee")?;
        let iterator = heap.well_known(WellKnownSymbol::Iterator)?;
        let values = heap.intrinsic(Intrinsic::ArrayValues)?;
        let callee = if let Some(id) = callee {
            data(Value::Object(id))
        } else {
            let thrower = heap.intrinsic(Intrinsic::ThrowTypeError)?;
            Descriptor {
                enumerable: false,
                configurable: false,
                kind: Kind::Accessor {
                    get: Some(thrower),
                    set: Some(thrower),
                },
            }
        };
        for (key, descriptor) in [
            (
                PropertyKey::String(length),
                data(Value::Number(f64::from(count))),
            ),
            (PropertyKey::Symbol(iterator), data(Value::Object(values))),
            (PropertyKey::String(name), callee),
        ] {
            if !heap.define(host, budget, object, key, descriptor.into())? {
                return Err(Fault::InvalidState);
            }
        }
        // Check the new tail and its owner in the same writable view.
        let realm = heap.realm();
        let last = heap
            .slot_count()?
            .checked_sub(1)
            .ok_or(Fault::InvalidState)?;
        let owner = offset(object.index())?;
        heap.writable(owner)?;
        let slots = heap.slots.write()?;
        let [row, tail] = slots
            .get_disjoint_mut([owner, offset(last)?])
            .map_err(|_| Fault::Capacity)?;
        let row = row.object_mut(object)?;
        let Entry::Property(property) = tail.0 else {
            return Err(Fault::InvalidState);
        };
        if row.kind != ObjectKind::Ordinary
            || row.realm != realm
            || row.last() != Some(last)
            || property.owner != object
            || property.key != PropertyKey::String(name)
        {
            return Err(Fault::InvalidState);
        }
        if let Kind::Accessor { get: thrower, .. } = callee.kind
            && !matches!(property.stored, Some(Stored::Own(Descriptor {
                enumerable: false, configurable: false, kind: Kind::Accessor { get, set }
            })) if get == thrower && set == thrower)
        {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        row.kind = ObjectKind::Arguments { mapped };
        Ok((heap, object))
    }
}

/// A method already has its target. A class gets its home from its own
/// fixed prototype property, never from a second caller-supplied id.
#[derive(Clone, Copy, Debug)]
pub enum FunctionHome {
    Method(ObjectId),
    Class,
}

/// Native reactions that can be staged individually. Await handlers
/// must instead be linked together by `PromiseFunctions::await_pair`.
#[derive(Clone, Copy)]
pub enum ReactionKind {
    UnwrapIterator { done: bool },
    RejectIterator(ObjectId),
}

/// Interning the names requires at most three slots and ten code units.
/// Each function takes three more slots for the function and its properties.
pub struct PromiseFunctions<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    prototype: Option<ObjectId>,
    length: StringId,
    name: StringId,
    empty: StringId,
}

impl<'a, H: HeapHost> PromiseFunctions<'a, H> {
    pub fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        let prototype = heap.intrinsic(Intrinsic::FunctionPrototype)?;
        Self::with_prototype(host, budget, heap, Some(prototype))
    }

    pub fn with_prototype(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        prototype: Option<ObjectId>,
    ) -> Result<Self, Fault<H::Error>> {
        Ok(Self {
            prototype,
            length: heap.intern_str(host, budget, "length")?,
            name: heap.intern_str(host, budget, "name")?,
            empty: heap.intern_str(host, budget, "")?,
            host,
            budget,
            heap,
        })
    }

    pub fn callbacks(
        &mut self,
        pair: jillclimb_jobs::Resolver,
    ) -> Result<jillclimb_jobs::Callbacks, Fault<H::Error>> {
        Ok(jillclimb_jobs::Callbacks {
            resolve: self.function(jillclimb_jobs::Function::Resolve(pair))?,
            reject: self.function(jillclimb_jobs::Function::Reject(pair))?,
        })
    }

    /// Create a callback to receive the two functions provided by a
    /// guest constructor during `NewPromiseCapability`.
    pub fn executor(&mut self) -> Result<ObjectId, Fault<H::Error>> {
        let id = self
            .heap
            .create_executor(self.host, self.budget, self.prototype)?;
        self.metadata(id, 2)?;
        Ok(id)
    }

    /// Keep a combinator handler inert until its batch links the whole element.
    fn element_shell(&mut self) -> Result<ObjectId, Fault<H::Error>> {
        self.create(ObjectKind::Ordinary, 1)
    }

    /// Make both cleanup callbacks for a dynamic call to `then`.
    pub fn finally(
        &mut self,
        ctor: ObjectId,
        callback: ObjectId,
    ) -> Result<[ObjectId; 2], Fault<H::Error>> {
        let mut make = |rejected| {
            self.function(jillclimb_jobs::Function::Finally {
                ctor,
                callback,
                rejected,
            })
        };
        Ok([make(false)?, make(true)?])
    }

    /// A zero-argument callback reinstates the original completion.
    pub fn thunk(
        &mut self,
        outcome: jillclimb_jobs::Settlement,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.function(jillclimb_jobs::Function::Thunk(outcome))
    }

    fn function(&mut self, kind: jillclimb_jobs::Function) -> Result<ObjectId, Fault<H::Error>> {
        let length = u8::from(!matches!(kind, jillclimb_jobs::Function::Thunk(_)));
        self.create(ObjectKind::PromiseFunction(kind), length)
    }

    /// Drop both shells on failure. Only the issuing heap can turn an
    /// output into callbacks and hide the completed pair.
    pub fn await_pair(
        self,
        source: ObjectId,
        output: Option<jillclimb_jobs::AwaitOutput>,
    ) -> Result<(ObjectId, jillclimb_jobs::Reactions), Fault<H::Error>> {
        let mut batch = self.heap.batch();
        let mut functions = PromiseFunctions {
            heap: &mut batch,
            ..self
        };
        let shells = functions.shells()?;
        batch.commit_await(source, output, shells)
    }

    // Neither shell can be captured as a home object or proxy target before
    // the owning batch assigns both of their permanent roles.
    fn shells(&mut self) -> Result<jillclimb_jobs::Callbacks, Fault<H::Error>> {
        Ok(jillclimb_jobs::Callbacks {
            resolve: self.create(ObjectKind::Ordinary, 1)?,
            reject: self.create(ObjectKind::Ordinary, 1)?,
        })
    }

    /// Stage a callable native reaction with length one and an empty name.
    pub fn reaction(&mut self, reaction: ReactionKind) -> Result<ObjectId, Fault<H::Error>> {
        let kind = match reaction {
            ReactionKind::UnwrapIterator { done } => ObjectKind::IteratorUnwrap(done),
            ReactionKind::RejectIterator(id) => {
                let handler = self.heap.create_iterator_capture(
                    self.host,
                    self.budget,
                    id,
                    IteratorCapture::Reject,
                )?;
                self.metadata(handler, 1)?;
                return Ok(handler);
            }
        };
        self.create(kind, 1)
    }

    fn create(&mut self, kind: ObjectKind, length: u8) -> Result<ObjectId, Fault<H::Error>> {
        let id = self
            .heap
            .create_object(self.host, self.budget, kind, self.prototype)?;
        self.metadata(id, length)?;
        Ok(id)
    }

    fn metadata(&mut self, id: ObjectId, length: u8) -> Result<(), Fault<H::Error>> {
        for (key, value) in [
            (self.length, Value::Number(f64::from(length))),
            (self.name, Value::String(self.empty)),
        ] {
            let descriptor = Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Data {
                    value,
                    writable: false,
                },
            };
            if !self.heap.define(
                self.host,
                self.budget,
                id,
                PropertyKey::String(key),
                descriptor.into(),
            )? {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }
}

#[must_use]
pub struct Batch<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    cursor: Cursor,
    floor: Option<Floor>,
}

impl<'scope, H: HeapHost> Batch<'scope, H> {
    /// A boxed target may be provisional. Keep the batch's exclusive
    /// heap borrow alive until the cursor's last use so rollback cannot
    /// recycle its target or its property links under the cursor.
    pub fn own_keys(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<OwnKeys<'scope>, Fault<H::Error>> {
        let order = self.heap.key_order(host, budget, id)?;
        let owner = self.heap.identify_cursors()?;
        Ok(OwnKeys::new(owner, order))
    }
}

impl<H: HeapHost> Batch<'_, H> {
    /// Publish a fresh Locale with its immutable internal tag. Validate
    /// the receiving heap's text after staging the last host write.
    pub fn commit_locale(
        mut self,
        host: &H,
        budget: &mut Budget,
        tag: StringId,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let locale = self.insert_object(host, budget, ObjectKind::Locale(tag), prototype)?;
        if !canonical_locale(self.string(tag)?, &mut || budget.poll(host))? {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        self.commit();
        Ok(locale)
    }

    /// A getter can expose a staged receiver to guest code. Publish the
    /// entire prefix before issuing its continuation. No outer batch may
    /// still roll it back and recycle its object ids.
    pub fn publish_getter<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        state: T,
    ) -> Result<PendingGetter<T>, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        self.heap.check_payer(budget)?;
        let owner = self.heap.identify_cursors()?;
        budget.check(host)?;
        let Some(Floor::Reserved(start) | Floor::Prefix(start)) = &mut self.heap.floor else {
            return Err(Fault::InvalidState);
        };
        self.cursor = self.heap.cursor;
        *start = self.cursor.slots;
        Ok(PendingGetter { owner, state })
    }

    /// Resolve both ends in the same writable view. A class points forward
    /// to the prototype just defined; ordinary methods only point backward.
    pub fn set_home(
        &mut self,
        function: ObjectId,
        source: FunctionHome,
    ) -> Result<(), Fault<H::Error>> {
        let heap = &mut *self.heap;
        let index = offset(function.index())?;
        heap.writable(index)?;
        let slots = heap
            .slots
            .write()?
            .get_mut(..heap.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let home = match source {
            FunctionHome::Method(id) if id.index() < function.index() => id,
            FunctionHome::Method(_) => return Err(Fault::InvalidState),
            FunctionHome::Class => {
                let units = heap
                    .units
                    .read()?
                    .get(..heap.cursor.units)
                    .ok_or(Fault::Capacity)?;
                class_home(
                    Strings {
                        slots,
                        units,
                        owner: heap.cursor_owner.as_ref(),
                        last: heap.cursor.last_string,
                        roots: heap.cursor.roots,
                    },
                    function,
                )?
            }
        };
        let target = slots
            .get_mut(offset(home.index())?)
            .ok_or(Fault::InvalidState)?
            .object_mut(home)?;
        if target.prototype.flags().role == ObjectRole::ImportShell
            || !matches!(
                (source, target.kind),
                (_, ObjectKind::Ordinary) | (FunctionHome::Method(_), ObjectKind::Function { .. })
            )
        {
            return Err(Fault::InvalidState);
        }
        let object = slots
            .get_mut(index)
            .ok_or(Fault::InvalidState)?
            .object_mut(function)?;
        let ObjectKind::Function {
            home: current @ None,
            ..
        } = &mut object.kind
        else {
            return Err(Fault::InvalidState);
        };
        *current = Some(home);
        heap.cursor.capture(home);
        Ok(())
    }

    /// Select an unpublished table for bootstrap. Rollback restores both
    /// the previous active realm and the heap's logical extent.
    pub fn append_roots(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scope: NonZeroU32,
    ) -> Result<RealmId, Fault<H::Error>> {
        self.check_payer(budget)?;
        self.intrinsic(Intrinsic::Global)?;
        // Only a previously committed realm may publish its scope to
        // host storage. Admit one new table per top-level batch.
        let previous = self.heap.cursor.last_global;
        if self.floor.is_some()
            || previous != self.cursor.last_global
            || previous.is_some_and(|(_, prior)| prior >= scope)
        {
            return Err(Fault::InvalidState);
        }
        let index = self.heap.cursor.slots;
        let start = index.checked_add(1).ok_or(Fault::Overflow)?;
        let end = start
            .checked_add(Intrinsic::ALL.len())
            .ok_or(Fault::Overflow)?;
        let realm = RealmId::new(encode(start)?);
        let owner = self.heap.identify_cursors()?;
        let (prefix, slots) = self
            .heap
            .available_slots()?
            .get_mut(..end)
            .ok_or(Fault::Capacity)?
            .split_at_mut_checked(index)
            .ok_or(Fault::Capacity)?;
        let predecessor = if let Some((prior, old_scope)) = previous {
            let pos = prior.index().checked_sub(1).ok_or(Fault::InvalidState)?;
            let Some(HeapSlot(Entry::Realm(link))) = prefix.get_mut(offset(pos)?) else {
                return Err(Fault::InvalidState);
            };
            link.resolve(Some(owner), previous, pos)?;
            Some((link, GlobalLink::committed(owner, prior, old_scope)))
        } else {
            None
        };
        budget.charge(host, Resource::Fuel, slots.len())?;
        let (header, roots) = slots.split_first_mut().ok_or(Fault::InvalidState)?;
        if let Some((slot, committed)) = predecessor {
            // The old scope remains correct even if this batch rolls back.
            *slot = committed;
        }
        header.0 = Entry::Realm(GlobalLink::newest(owner, realm));
        for (root, index) in roots.iter_mut().zip(start..end) {
            root.0 = Entry::VacantRoot(RootVacancy::new(owner, encode(index)?));
        }
        self.heap.cursor.slots = end;
        self.heap.cursor.realm = realm;
        self.heap.cursor.last_global = Some((realm, scope));
        Ok(realm)
    }

    /// Publish only after the owner has accepted this link. Dropping the
    /// batch before commit leaves the previous binding and heap intact.
    pub fn create_export(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: u32,
        value: Option<Value>,
    ) -> Result<ExportId, Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let cell = ExportCell::new(encode(self.heap.cursor.slots)?, owner, value)
            .ok_or(Fault::InvalidState)?;
        if let Some(value) = value {
            self.check_value(value)?;
        }
        let place = self.heap.parked_place()?;
        self.heap.push(host, budget, Entry::Export(place, cell))?;
        Ok(cell.id)
    }

    /// Allocate a private record in the same batch as primitive boxing.
    pub fn start_for_in(
        &mut self,
        host: &H,
        budget: &mut Budget,
        object: Option<ObjectId>,
    ) -> Result<ForInId, Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(object) = object {
            self.heap.object(object)?;
        }
        let state = ForIn::new(object);
        let token = ParkedToken::new(self.heap.parked_place()?);
        Ok(ForInId(self.heap.push(
            host,
            budget,
            Entry::ForIn(state, None, token),
        )?))
    }

    /// Mark the current asynchronous stack disposed with its promise.
    pub fn commit_async_disposal(
        self,
        host: &H,
        budget: &mut Budget,
        receiver: ObjectId,
    ) -> Result<Option<ResourceCursor<Action>>, Fault<H::Error>> {
        self.heap.floor = self.floor;
        let owner = self.heap.funded(budget)?.owned_stack(receiver)?;
        let stack = owner.stack;
        let Resources::Async(root) = stack.resources() else {
            return Err(Fault::InvalidState);
        };
        self.commit_stack(host, budget, owner, StackEdit::Dispose)?;
        Ok(root.cursor(stack.head))
    }

    /// Create the moved alias and transfer the current list together.
    pub fn commit_stack_move(
        self,
        host: &H,
        budget: &mut Budget,
        receiver: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.heap.floor = self.floor;
        let owner = self.heap.funded(budget)?.owned_stack(receiver)?;
        let stack = owner.stack;
        let id = self.heap.insert_object(
            host,
            budget,
            ObjectKind::DisposableStack(Stack::Moved(stack.root)),
            prototype,
        )?;
        self.commit_stack(host, budget, owner, StackEdit::Move(id))?;
        Ok(id)
    }

    fn commit_stack(
        self,
        host: &H,
        budget: &mut Budget,
        owner: OwnedStack,
        edit: StackEdit,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.edit_stack(host, budget, owner, edit)?;
        self.commit();
        Ok(())
    }

    pub fn array_iterator(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: ObjectId,
        kind: ArrayIteration,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.heap.object(source)?;
        self.insert_object(
            host,
            budget,
            ObjectKind::ArrayIterator {
                array: Some(source),
                index: 0,
                kind,
            },
            prototype,
        )
    }

    /// A reentrant length getter may have advanced or exhausted this
    /// iterator. Apply exactly the slot change required by the outer call.
    pub fn commit_array_step(
        mut self,
        host: &H,
        budget: &mut Budget,
        step: ArrayStep,
    ) -> Result<(), Fault<H::Error>> {
        let cursor = self.cursor_slot(host, budget, step.cursor.owner, step.cursor.iterator)?;
        step.advance(cursor)?;
        self.commit();
        Ok(())
    }

    /// Publish an admitted shell change with the batch without lending
    /// an infallible write across another cancellation point.
    pub fn commit_kind(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let index = offset(id.index())?;
        self.heap.writable_from(index, self.floor)?;
        let change = self.heap.change(kind)?;
        let slots = self.heap.slots.write()?;
        let slot = slots.get_mut(index).ok_or(Fault::Capacity)?;
        let object = slot.object_mut(id)?;
        budget.check(host)?;
        object.change_kind(change)?;
        self.commit();
        Ok(())
    }

    /// Issue both handlers and derive the next link from the live head.
    /// All fallible writes precede publication to the existing group.
    pub fn commit_handlers(
        mut self,
        host: &H,
        budget: &mut Budget,
        first: Option<ObjectId>,
        callbacks: jillclimb_jobs::Callbacks,
        kind: jillclimb_promise_elements::Kind,
    ) -> Result<(ObjectId, jillclimb_jobs::Callbacks), Fault<H::Error>> {
        use jillclimb_jobs::{Callbacks, Function};
        use jillclimb_promise_elements::{Element, Kind};

        self.heap.check_payer(budget)?;
        // A later rollback must not recycle the slots of an attached pair.
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let mut functions = PromiseFunctions::new(host, budget, &mut self)?;
        let (primary, callback, pair) = match kind {
            Kind::All => {
                let resolve = functions.element_shell()?;
                (
                    resolve,
                    callbacks.resolve,
                    Callbacks {
                        resolve,
                        ..callbacks
                    },
                )
            }
            Kind::Any => {
                let reject = functions.element_shell()?;
                (
                    reject,
                    callbacks.reject,
                    Callbacks {
                        reject,
                        ..callbacks
                    },
                )
            }
            Kind::AllSettled => {
                let pair = functions.shells()?;
                (pair.resolve, callbacks.resolve, pair)
            }
        };
        if let Some(id) = first {
            budget.charge(host, Resource::Fuel, 1)?;
            self.heap.writable_from(offset(id.index())?, self.floor)?;
        }
        let cursor = self.heap.cursor;
        let slots = self.heap.slots.write()?;
        let row = slots
            .get_mut(offset(callback.index())?)
            .ok_or(Fault::InvalidState)?;
        if !row.object_mut(callback)?.kind.is_callable() {
            return Err(Fault::InvalidState);
        }
        let (item, updated) = if let Some(id) = first {
            let mut head = element(slots, id)?
                .open(kind, callback)
                .map_err(Fault::widen)?;
            let item = head.append(primary).map_err(Fault::widen)?;
            (item, Some(head.element()))
        } else {
            (
                Element::head(primary, kind, callback).map_err(Fault::widen)?,
                None,
            )
        };
        let mut stage = |id: ObjectId, function| {
            let row = slots.get_mut(offset(id.index())?).ok_or(Fault::Capacity)?;
            let object = row.object_mut(id)?;
            object.change_kind::<H::Error>(cursor.change(KindWrite::Handler(function)))
        };
        stage(primary, Function::Element(item))?;
        if kind == Kind::AllSettled {
            stage(pair.reject, Function::RejectElement(primary))?;
        }
        budget.check(host)?;
        if let Some(head) = updated {
            *element(slots, head.id())? = head;
        }
        self.commit();
        Ok((primary, pair))
    }

    /// Publish the output together with one live transition.
    pub fn commit_element(
        self,
        host: &H,
        budget: &mut Budget,
        step: ElementStep,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        if self.floor.is_some() || self.heap.cursor_owner != Some(step.callback.owner) {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap
            .writable_from(offset(step.next.id().index())?, self.floor)?;
        if !step.closing {
            let (Ok(value) | Err(value)) = step.next.result().ok_or(Fault::InvalidState)?;
            self.heap.check_value(value)?;
        }
        let slots = self.heap.slots.write()?;
        budget.check(host)?;
        step.apply(slots)?;
        self.commit();
        Ok(())
    }

    /// Publish the iterator result and the new position together.
    pub fn commit_lazy_step(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        step: Option<LazyYield>,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.floor = self.floor;
        if let Some(step) = step {
            let ObjectKind::IteratorHelper(Helper::Executing(before)) = self.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            let state = Helper::Suspended(before.advance(step).ok_or(Fault::InvalidState)?);
            self.check_lazy_capture(id.index(), state)?;
            let object = self.heap.object_mut(id)?;
            if object.kind != ObjectKind::IteratorHelper(Helper::Executing(before)) {
                return Err(Fault::InvalidState);
            }
            budget.check(host)?;
            object.kind = ObjectKind::IteratorHelper(state);
        } else {
            self.heap.finish_lazy_step(host, budget, id)?;
        }
        self.commit();
        Ok(())
    }

    /// Extend only the destination's history. If any check fails, the
    /// staged result and lists roll back and the helper can retry.
    pub fn commit_buffered_step(
        mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        row: Option<&[Value]>,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        if let Some(items) = row {
            let ObjectKind::IteratorHelper(Helper::Reading(before)) = self.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            if usize::try_from(before.width.get()).map_err(|_| Fault::Overflow)? != items.len()
                || !self
                    .kind(before.next.ok_or(Fault::InvalidState)?)?
                    .is_callable()
            {
                return Err(Fault::InvalidState);
            }
            let kind = retain_window(host, budget, &mut self, before.kind, items)?;
            budget.charge(host, Resource::Fuel, 1)?;
            self.heap.floor = self.floor;
            let object = self.heap.object_mut(id)?;
            if object.kind != ObjectKind::IteratorHelper(Helper::Reading(before)) {
                return Err(Fault::InvalidState);
            }
            budget.check(host)?;
            object.kind = ObjectKind::IteratorHelper(Helper::Buffered(Buffered { kind, ..before }));
        } else {
            budget.charge(host, Resource::Fuel, 1)?;
            self.heap.floor = self.floor;
            self.heap.finish_buffered_step(host, budget, id)?;
        }
        self.commit();
        Ok(())
    }

    /// Publish the staged result only while the writable iterator still
    /// carries the position from which that result was read.
    pub fn commit_collection_step(
        mut self,
        host: &H,
        budget: &mut Budget,
        step: CollectionStep<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let cursor = self.cursor_slot(host, budget, step.owner, step.iterator)?;
        step.advance(cursor)?;
        self.commit();
        Ok(())
    }

    /// Advance only the cursor that yielded this point on the issuing heap.
    pub fn commit_string_step(
        mut self,
        host: &H,
        budget: &mut Budget,
        step: StringStep,
    ) -> Result<(), Fault<H::Error>> {
        let cursor = self.cursor_slot(host, budget, step.owner, step.iterator)?;
        step.advance(cursor)?;
        self.commit();
        Ok(())
    }

    /// Publish the result and advance only the cursor that produced it.
    pub fn commit_segment(
        mut self,
        host: &H,
        budget: &mut Budget,
        step: SegmentStep,
    ) -> Result<(), Fault<H::Error>> {
        let cursor = self.cursor_slot(host, budget, step.owner, step.iterator)?;
        step.advance(cursor)?;
        self.commit();
        Ok(())
    }

    /// Detached steps may survive heap growth. Rejoin the live payer and
    /// check cancellation after the host supplies the actual writable slot.
    fn cursor_slot<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        owner: HeapIdentity,
        iterator: ObjectId,
    ) -> Result<CursorSlot<'a>, Fault<H::Error>> {
        if self.floor.is_some() || self.heap.cursor_owner != Some(owner) {
            return Err(Fault::InvalidState);
        }
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.floor = self.floor;
        let cursor = &mut self.heap.object_mut(iterator)?.kind;
        budget.check(host)?;
        Ok(CursorSlot(cursor))
    }

    /// Publish results and advance the live helper in the same batch.
    pub fn commit_joint(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        step: JointStep,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if let JointStep::YieldConcat(active) = &step {
            self.heap.object(active.iterator)?;
            if !self.heap.kind(active.next)?.is_callable() {
                return Err(Fault::InvalidState);
            }
        }
        self.heap.floor = self.floor;
        let object = self.heap.object_mut(id)?;
        budget.check(host)?;
        step.apply(object)?;
        self.commit();
        Ok(())
    }

    /// Only two fresh, ordered shells can become hidden handlers. A raw
    /// callback pair carries no authority to complete a suspended frame.
    fn commit_await(
        self,
        source: ObjectId,
        output: Option<jillclimb_jobs::AwaitOutput>,
        jillclimb_jobs::Callbacks {
            resolve: owner,
            reject,
        }: jillclimb_jobs::Callbacks,
    ) -> Result<(ObjectId, jillclimb_jobs::Reactions), Fault<H::Error>> {
        let realm = self.heap.realm();
        if source.index() >= owner.index()
            || !matches!(self.heap.kind(source)?, ObjectKind::Promise(promise) if promise.id()==source)
        {
            return Err(Fault::InvalidState);
        }
        let output = if let Some(output) = output {
            let arena = self.heap.cursor_owner.ok_or(Fault::InvalidState)?;
            let callbacks = output.enter(arena.0).ok_or(Fault::InvalidState)?;
            if callbacks.reject.index() >= owner.index()
                || self.heap.realm_of(callbacks.resolve)? != realm
            {
                return Err(Fault::InvalidState);
            }
            Some(callbacks)
        } else {
            None
        };
        let a = offset(owner.index())?;
        let b = offset(reject.index())?;
        self.heap.writable(a)?;
        self.heap.writable(b)?;
        let [first, second] = self
            .heap
            .available_slots()?
            .get_disjoint_mut([a, b])
            .map_err(|_| Fault::Capacity)?;
        let first = first.object_mut(owner)?;
        let second = second.object_mut(reject)?;
        for shell in [&*first, &*second] {
            if shell.realm != realm
                || shell.prototype.flags().role != ObjectRole::Unclaimed
                || !matches!(shell.kind, ObjectKind::Ordinary)
            {
                return Err(Fault::InvalidState);
            }
        }
        let pair = AwaitHandlers {
            realm,
            source,
            owner,
            reject,
            output,
        };
        let [yes, no] = pair.kinds(true);
        first.kind = yes;
        second.kind = no;
        self.commit();
        Ok((
            owner,
            jillclimb_jobs::Reactions::Await {
                fulfilled: owner,
                rejected: reject,
            },
        ))
    }

    /// Publish the batch and its promise reaction together. No callback
    /// can fail after the queue has acquired links into the batch.
    pub fn commit_reaction(
        self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        id: ObjectId,
        reactions: jillclimb_jobs::Reactions,
        realm: RealmId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        match reactions {
            // Disposal must change its output phase together with the source.
            jillclimb_jobs::Reactions::Dispose(_) => return Err(Fault::InvalidState),
            jillclimb_jobs::Reactions::Await {
                fulfilled,
                rejected,
            } => {
                // A later batch cannot attach another reaction to these handlers.
                self.heap.writable(offset(fulfilled.index())?)?;
                let pair = AwaitHandlers::active(self.heap, fulfilled)?;
                if pair.owner != fulfilled || pair.reject != rejected || pair.source != id {
                    return Err(Fault::InvalidState);
                }
            }
            jillclimb_jobs::Reactions::Then {
                fulfilled,
                rejected,
                capability,
            } => {
                // Ordinary Promise edges may not claim internal await handlers,
                // even on the unselected branch or through forwarding callbacks.
                for edge in [
                    fulfilled,
                    rejected,
                    Some(capability.resolve),
                    Some(capability.reject),
                ]
                .into_iter()
                .flatten()
                {
                    if !self.heap.object::<H::Error>(edge)?.kind.is_callable() {
                        return Err(Fault::InvalidState);
                    }
                }
            }
        }
        self.heap.floor = self.floor;
        let destination = self.heap.edit_promise(host, budget, id)?;
        destination
            .edit
            .then(jobs, destination.host, destination.budget, reactions, realm)?;
        self.commit();
        Ok(())
    }

    /// Stage both captures from the selected delivery. Failed issuance
    /// discards these unpublished slots with the rest of the batch.
    pub fn issue_callbacks(
        mut self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        prepared: jillclimb_jobs::Issue,
        prototype: Option<ObjectId>,
    ) -> Result<jillclimb_jobs::Callbacks, Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        use jillclimb_jobs::Function;
        let callbacks =
            PromiseFunctions::with_prototype(host, budget, &mut self, prototype)?.shells()?;
        let pair = prepared.resolver();
        for (id, function) in [
            (callbacks.resolve, Function::Resolve(pair)),
            (callbacks.reject, Function::Reject(pair)),
        ] {
            let change = self.heap.cursor.change(KindWrite::Handler(function));
            let slot = self.heap.object_mut(id)?;
            slot.change_kind(change)?;
        }
        self.commit_issue(host, budget, jobs, prepared)?;
        Ok(callbacks)
    }

    /// Publish the new callbacks as the job releases its resolving pair.
    pub fn commit_issue(
        self,
        host: &H,
        budget: &mut Budget,
        jobs: &mut jillclimb_jobs::Jobs<H>,
        prepared: jillclimb_jobs::Issue,
    ) -> Result<(), Fault<H::Error>>
    where
        H: jillclimb_jobs::JobHost<RequestOwner = RequestOwner>,
    {
        self.heap.floor = self.floor;
        let destination = self
            .heap
            .edit_promise(host, budget, prepared.resolver().promise())?;
        destination.edit.issue(
            &RequestOwner(()),
            jobs,
            destination.host,
            destination.budget,
            prepared,
        )?;
        self.commit();
        Ok(())
    }

    /// Publish together with a final write, for example an update of
    /// `RegExp.lastIndex`. Accessors and virtual properties require VM steps.
    pub fn commit_set(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        let index = self.data_write(host, budget, id, key, value)?;
        self.heap.floor = self.floor;
        let current = self.heap.property_update(id, key, index)?.value()?;
        budget.check(host)?;
        *current = value;
        self.commit();
        Ok(())
    }

    /// Return the matcher only after its permanent property exists. The
    /// pattern parser checks syntax before interning these heap spellings.
    pub fn commit_matcher(
        mut self,
        host: &H,
        budget: &mut Budget,
        prototype: Option<ObjectId>,
        source: StringId,
        flags: StringId,
        legacy: bool,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.string(source)?;
        self.string(flags)?;
        let kind = ObjectKind::RegExp {
            source,
            flags,
            legacy,
        };
        let id = self.heap.insert_object(host, budget, kind, prototype)?;
        let key = PropertyKey::String(self.intern(host, budget, &LAST_INDEX.map(u16::from))?);
        let descriptor = Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Number(0.0),
                writable: true,
            },
        };
        if !self.define(host, budget, id, key, descriptor.into())? {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        self.commit();
        Ok(id)
    }

    /// Annex B installs the new pattern even if strict reset fails. Only
    /// the two spellings and the value of a writable lastIndex may change.
    pub fn commit_recompile(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        source: StringId,
        flags: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        self.string(source)?;
        self.string(flags)?;
        let key = PropertyKey::String(
            self.find(host, budget, &LAST_INDEX.map(u16::from))?
                .ok_or(Fault::InvalidState)?,
        );
        let Some(Located {
            index: Some(index),
            descriptor:
                Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind: Kind::Data { writable, .. },
                },
        }) = self
            .heap
            .locate(host, budget, id, self.heap.object(id)?, key)
            .map_err(Fault::widen)?
        else {
            return Err(Fault::InvalidState);
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let reset = Value::Number(0.0);
        if writable && self.data_write(host, budget, id, key, reset)? != index {
            return Err(Fault::InvalidState);
        }
        let target = offset(id.index())?;
        let index = offset(index)?;
        self.heap.writable_from(target, self.floor)?;
        self.heap.writable_from(index, self.floor)?;
        let [obj, prop] = self
            .heap
            .slots
            .write()?
            .get_disjoint_mut([target, index])
            .map_err(|_| Fault::InvalidState)?;
        let ObjectKind::RegExp {
            source: old_source,
            flags: old_flags,
            ..
        } = &mut obj.object_mut(id)?.kind
        else {
            return Err(Fault::InvalidState);
        };
        let Entry::Property(property) = &mut prop.0 else {
            return Err(Fault::InvalidState);
        };
        property.previous_for(id, encode(index)?)?;
        if property.key != key {
            return Err(Fault::InvalidState);
        }
        let Some(Stored::Own(Descriptor {
            configurable: false,
            enumerable: false,
            kind:
                Kind::Data {
                    value,
                    writable: current,
                },
        })) = &mut property.stored
        else {
            return Err(Fault::InvalidState);
        };
        if *current != writable {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        *old_source = source;
        *old_flags = flags;
        if writable {
            *value = reset;
        }
        self.commit();
        Ok(writable)
    }

    /// Atomically publish the optional match history, lastIndex write,
    /// iterator transition and newly created results. Obtain every mutable
    /// destination from a single checked host view before changing any slot.
    pub fn commit_regexp(
        self,
        host: &H,
        budget: &mut Budget,
        history: Option<&jillclimb_regexp_record::History>,
        write: Option<(ObjectId, PropertyKey, Value)>,
        done: Option<ObjectId>,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        if history.is_none() && write.is_none() && done.is_none() {
            budget.check(host)?;
            self.commit();
            return Ok(());
        }
        let mut fields = 0..0;
        let history = if let Some(history) = history {
            budget.charge(host, Resource::Fuel, 11)?;
            if !history.valid(|id| self.heap.string(id).map(<[u16]>::len))? {
                return Err(Fault::InvalidState);
            }
            let id = self.heap.intrinsic(Intrinsic::RegExp)?;
            let index = offset(id.index())?;
            self.heap.writable_from(index, self.floor)?;
            // Resolve the constructor and both records in the same writable view.
            fields = index..index.checked_add(3).ok_or(Fault::Overflow)?;
            Some((self.heap.realm(), id, history))
        } else {
            None
        };
        let mut property = 0..0;
        if let Some((id, key, value)) = write {
            let index = self.data_write(host, budget, id, key, value)?;
            self.heap.writable_from(offset(id.index())?, self.floor)?;
            let index = offset(index)?;
            self.heap.writable_from(index, self.floor)?;
            property = index..index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let mut iterator = 0..0;
        if let Some(id) = done {
            let index = offset(id.index())?;
            self.heap.writable_from(index, self.floor)?;
            iterator = index..index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        budget.charge(host, Resource::Fuel, 1)?;
        let slots = self.heap.slots.write();
        budget.check(host)?;
        let slots = slots?
            .get_mut(..self.heap.cursor.slots)
            .ok_or(Fault::Capacity)?;
        let index = encode(property.start)?;
        let [fields, property, iterator] = slots
            .get_disjoint_mut([fields, property, iterator])
            .map_err(|_| Fault::InvalidState)?;
        let fields = if let Some((realm, ctor, history)) = history {
            let [
                HeapSlot(Entry::Object(object)),
                HeapSlot(Entry::RegExpHead(head_slot, head)),
                HeapSlot(Entry::RegExpTail(tail_slot, tail)),
            ] = fields
            else {
                return Err(Fault::InvalidState);
            };
            object.check_history(realm, ctor, *head_slot, *tail_slot)?;
            Some((head, tail, history))
        } else {
            None
        };
        let property = if let Some((id, key, value)) = write {
            let [slot] = property else {
                return Err(Fault::InvalidState);
            };
            Some((PropertyUpdate::own_value(slot, id, key, index)?, value))
        } else {
            None
        };
        let done = if let Some(id) = done {
            let [slot] = iterator else {
                return Err(Fault::InvalidState);
            };
            let ObjectKind::RegExpStringIterator { done, .. } = &mut slot.object_mut(id)?.kind
            else {
                return Err(Fault::InvalidState);
            };
            Some(done)
        } else {
            None
        };
        budget.check(host)?;
        if let Some((head, tail, history)) = fields {
            (*head, *tail) = history.split();
        }
        if let Some((current, value)) = property {
            *current = value;
        }
        if let Some(done) = done {
            *done = true;
        }
        self.commit();
        Ok(())
    }

    fn data_write(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
        value: Value,
    ) -> Result<u32, Fault<H::Error>> {
        let object = self.heap.object(id)?;
        let Some(Located {
            index: Some(index),
            descriptor,
        }) = self
            .heap
            .locate(host, budget, id, object, key)
            .map_err(Fault::widen)?
        else {
            return Err(Fault::InvalidState);
        };
        let Kind::Data { writable: true, .. } = descriptor.kind else {
            return Err(Fault::InvalidState);
        };
        self.heap.check_value(value)?;
        Ok(index)
    }

    /// Publish staged values through a single atomic property definition.
    /// Array length truncation can delete elements even on refusal, so its
    /// caller must resolve the conversions and handle partial shrinkage.
    pub fn commit_define(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
        descriptor: Partial,
    ) -> Result<bool, Fault<H::Error>> {
        budget.check(host)?;
        if matches!(self.heap.kind(id)?, ObjectKind::Array { .. })
            && let PropertyKey::String(name) = key
            && self.heap.string(name)? == LENGTH
        {
            return Err(Fault::Unsupported);
        }
        // Keep the enclosing batch's write boundary. The last write either
        // succeeds atomically or Drop discards everything staged in this batch.
        self.heap.floor = self.floor;
        if self.heap.define(host, budget, id, key, descriptor)? {
            self.commit();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Commit one newly captured method or one half of a private accessor.
    /// Instance definitions stay hidden on the constructor. Static members
    /// become brands on the constructor itself.
    pub fn define_private_method(
        self,
        host: &H,
        budget: &mut Budget,
        class: ObjectId,
        name: PrivateId,
        declaration: PrivateDeclaration,
        is_static: bool,
    ) -> Result<bool, Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let method = declaration.function();
        let element = PrivateFunctions::Single(declaration);
        self.heap.writable(offset(method.index())?)?;
        let purpose = if is_static {
            ClassMember::StaticMethod
        } else {
            ClassMember::InstanceMethod
        };
        self.heap.member_functions(class, method, purpose)?;
        self.heap
            .writable_from(offset(class.index())?, self.floor)?;
        let member = if is_static {
            Member::Own(PrivateElement::Functions(element))
        } else {
            Member::Definition(element)
        };
        let constructor = self.heap.object(class)?;
        if !is_static && constructor.prototype.flags().methods_shared {
            return Err(Fault::InvalidState);
        }
        let mut next = constructor.private;
        while let Some(index) = next {
            let link = self.heap.class_member(host, budget, class, index)?;
            next = link.previous;
            if link.name != name {
                continue;
            }
            budget.check(host)?;
            let Some(pair) = link.pair(member) else {
                return Ok(false);
            };
            self.heap.floor = self.floor;
            let Entry::Private(link, _) = self.heap.slot_mut(offset(index.get())?)? else {
                return Err(Fault::InvalidState);
            };
            budget.check(host)?;
            pair.install(link)?;
            self.commit();
            return Ok(true);
        }
        self.heap.floor = self.floor;
        self.heap.link_private(host, budget, class, name, member)?;
        self.commit();
        Ok(true)
    }

    /// Publish the staged initializer and its field together. The code owner
    /// checks the function roles and authorizes the next constructor ordinal.
    pub fn commit_field(
        self,
        host: &H,
        budget: &mut Budget,
        field: ClassField,
        accepts: impl FnOnce(u32) -> bool,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.writable(offset(field.initializer.index())?)?;
        let mut link = self.heap.prepare_field(field)?;
        if let Some(prior) = self
            .heap
            .find_field(field.class, None, || budget.charge(host, Resource::Fuel, 1))?
        {
            link.ordinal = prior.ordinal.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if !accepts(link.ordinal) {
            return Err(Fault::InvalidState);
        }
        let index = self.heap.push(host, budget, Entry::ClassField(link))?;
        self.heap.cursor.last_field = Some(index);
        self.commit();
        Ok(())
    }

    /// The first evaluation publishes the frozen arrays and their site together.
    async fn commit_template(
        self,
        host: &H,
        budget: &mut Budget,
        site: TemplateSite,
        value: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.writable(offset(value.index())?)?;
        if self.heap.realm_of(value)? != self.heap.realm()
            || pin!(self.heap.template(host, budget, site))
                .await?
                .is_some()
            || !matches!(
                self.heap.kind(value)?,
                ObjectKind::Array {
                    writable: false,
                    ..
                }
            )
        {
            return Err(Fault::InvalidState);
        }
        budget.charge_fuel(host, 1).await?;
        let object = self.heap.object(value)?;
        object.check_ordinary_elements()?;
        if object.prototype.extensible() {
            return Err(Fault::InvalidState);
        }
        let mut next = object.last();
        while let Some(index) = next {
            budget.charge_fuel(host, 1).await?;
            if !self.heap.check_integrity(value, index, true, &mut next)? {
                return Err(Fault::InvalidState);
            }
        }
        let entry = Entry::Template {
            slot: self.heap.capture_slot()?,
            site,
            value,
            previous: self.heap.cursor.last_template,
            proof: Proof::default(),
        };
        let index = self.heap.push(host, budget, entry)?;
        self.heap.cursor.last_template = Some(index);
        self.commit();
        Ok(())
    }

    pub fn commit(mut self) {
        self.cursor = self.heap.cursor;
    }
}

impl<H: HeapHost + jillclimb_buffers::BufferHost> Batch<'_, H> {
    /// Publish a fresh Promise together with its exact job reservation.
    /// A failed comparison or cancellation drops both. An enclosing batch
    /// could rewind the Promise after the shared service accepted its token.
    pub async fn publish_waiter(
        mut self,
        host: &H,
        mut jobs: Reservation<'_, live::Jobs>,
        buffers: &jillclimb_buffers::Buffers<H>,
        waiter: jillclimb_jobs::Waiter,
        expected_promise: ObjectId,
        external: Option<SharedWait<'_>>,
    ) -> Result<jillclimb_shared_wait::Admission<()>, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        if let Some(shared) = &external {
            shared.agent.payer().check(&jobs)?;
        }
        let (promise, backing) =
            self.install_waiter(host, &jobs, external.is_some(), buffers, waiter)?;
        if promise != expected_promise {
            return Err(Fault::InvalidState);
        }
        if let Err(stop) = jobs.poll(host) {
            return Err(stop.fault());
        }
        if let Some(shared) = external {
            let token = self.wait_token(promise)?;
            let offset = waiter.byte_offset;
            let end = offset.checked_add(shared.width).ok_or(Fault::Overflow)?;
            let fresh = || buffers.wait_place(host, backing, offset..end);
            let registered = pin!(shared.agent.register(
                host,
                &mut jobs,
                fresh,
                shared.expected,
                token,
                &mut self.wait_agent
            ))
            .await
            .map_err(Fault::widen)?;
            match registered {
                jillclimb_shared_wait::Admission::Granted(()) => self.last_wait = token.get(),
                jillclimb_shared_wait::Admission::Full
                | jillclimb_shared_wait::Admission::NotEqual => return Ok(registered),
            }
        }
        self.commit();
        jobs.keep();
        Ok(jillclimb_shared_wait::Admission::Granted(()))
    }
}

impl<'a, H> Batch<'a, H>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    /// Only the outermost batch can make its owners permanent.
    pub fn collections<'store>(
        self,
        tables: &'store mut Collections<H>,
    ) -> Result<CollectionBatch<'a, 'store, H>, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        self.heap.check_collections(tables)?;
        Ok(CollectionBatch {
            owner: self.heap.identify_storage()?.0,
            batch: self,
            tables,
        })
    }
}

impl<H: HeapHost> Deref for Batch<'_, H> {
    type Target = Heap<H>;

    fn deref(&self) -> &Self::Target {
        self.heap
    }
}

impl<H: HeapHost> DerefMut for Batch<'_, H> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.heap
    }
}

impl<H: HeapHost> Drop for Batch<'_, H> {
    fn drop(&mut self) {
        self.heap.cursor = self.cursor;
        self.heap.floor = self.floor;
    }
}

/// The monitor rechecks the comparison atomically with registration.
/// The admitted waiter supplies the word's block, offset and Promise token.
pub struct SharedWait<'a> {
    pub agent: &'a jillclimb_shared_wait::Agent<'a>,
    pub width: usize,
    pub expected: u64,
}

/// Only a wait on isolated backing can complete without the monitor.
#[must_use]
pub struct WaitWake<'a, H: HeapHost + jillclimb_buffers::BufferHost> {
    slot: &'a mut jillclimb_jobs::Promise,
    woken: jillclimb_jobs::Promise,
    host: &'a H,
    budget: &'a mut Budget,
    buffers: &'a jillclimb_buffers::Buffers<H>,
    backing: Option<(
        jillclimb_buffers::BufferId,
        jillclimb_shared_wait::RegistrationOwner,
        NonZeroU32,
    )>,
    offset: usize,
    resolve: ObjectId,
    timed: bool,
}

impl<H: HeapHost + jillclimb_buffers::BufferHost> WaitWake<'_, H> {
    pub fn isolated(self) -> Result<ObjectId, Fault<H::Error>> {
        if self.backing.is_some() {
            return Err(Fault::InvalidState);
        }
        self.budget.check(self.host)?;
        self.publish()
    }

    /// The admitted backing determines whether enrollment is required.
    pub async fn consume(
        self,
        agent: Option<&jillclimb_shared_wait::Agent<'_>>,
        reason: jillclimb_shared_wait::Reason,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
        if !self.timed && matches!(reason, jillclimb_shared_wait::Reason::Timeout) {
            return Err(Fault::InvalidState);
        }
        let Some((backing, enrollment, token)) = self.backing else {
            return self.isolated().map(Some);
        };
        let agent = agent.ok_or(Fault::MissingCapability(
            jillclimb_policy::Capability::AtomicWait,
        ))?;
        self.budget.check(self.host)?;
        let end = self.offset.checked_add(4).ok_or(Fault::Overflow)?;
        let fresh = || {
            self.buffers
                .wait_place(self.host, backing, self.offset..end)
        };
        if !pin!(agent.remove(self.host, self.budget, fresh, token, reason, enrollment))
            .await
            .map_err(Fault::widen)?
        {
            return Ok(None);
        }
        self.publish().map(Some)
    }

    fn publish(self) -> Result<ObjectId, Fault<H::Error>> {
        // Admission checked committed Jobs. Monitor attempts only spend Fuel.
        // No host access or cancellation poll can split the two removals.
        if self.backing.is_some() || self.timed {
            self.budget.release(live::Jobs, 1)?;
        }
        *self.slot = self.woken;
        Ok(self.resolve)
    }
}

/// A table retains its owner independently of the heap. Publishing consumes
/// the batch so rollback cannot recycle that identity.
#[must_use]
pub struct CollectionBatch<'a, 'store, H: HeapHost + CollectionAccess> {
    owner: Identity,
    batch: Batch<'a, H>,
    tables: &'store mut Collections<H>,
}

impl<H> CollectionBatch<'_, '_, H>
where
    H: HeapHost + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    pub fn create(
        mut self,
        host: &H,
        budget: &mut Budget,
        kind: jillclimb_collection::Kind,
        prototype: ObjectId,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let owner = self.tables.create(
            jillclimb_collection::Owners::Heap(self.owner),
            host,
            budget,
            kind,
            |id, meter| {
                self.batch
                    .insert_object(host, meter, ObjectKind::Collection(id), Some(prototype))
            },
        )?;
        self.batch.heap.cursor.collections = CollectionOwners::Live;
        self.batch.commit();
        Ok(owner)
    }

    /// A cursor can only start on an already published strong collection.
    pub fn iterator(
        mut self,
        host: &H,
        budget: &mut Budget,
        id: CollectionId,
        mode: jillclimb_collection::Mode,
        prototype: ObjectId,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let (owner, cursor) = self.tables.iterator(id, mode)?;
        if self.batch.kind(owner)? != ObjectKind::Collection(id) {
            return Err(Fault::InvalidState);
        }
        let object = self.batch.insert_object(
            host,
            budget,
            ObjectKind::CollectionIterator(cursor),
            Some(prototype),
        )?;
        budget.check(host)?;
        self.batch.commit();
        Ok(object)
    }

    pub fn copy_set(
        mut self,
        host: &H,
        budget: &mut Budget,
        source: CollectionId,
        prototype: ObjectId,
    ) -> Result<CollectionId, Fault<H::Error>> {
        let copy = self.tables.copy_set(
            jillclimb_collection::Owners::Heap(self.owner),
            host,
            budget,
            source,
            |id, meter| {
                self.batch
                    .insert_object(host, meter, ObjectKind::Collection(id), Some(prototype))
            },
        )?;
        self.batch.heap.cursor.collections = CollectionOwners::Live;
        self.batch.commit();
        Ok(copy)
    }

    /// Publish the staged group array with its new or existing Map.
    pub fn map_group(
        mut self,
        host: &H,
        budget: &mut Budget,
        map: Option<CollectionId>,
        key: Value,
        group: ObjectId,
    ) -> Result<CollectionId, Fault<H::Error>> {
        self.batch.check_value(key)?;
        self.batch.object(group)?;
        let group = Value::Object(group);
        let id = if let Some(id) = map {
            if self.tables.kind(id)? != jillclimb_collection::Kind::Map
                || self.batch.kind(self.tables.owner(id)?)? != ObjectKind::Collection(id)
            {
                return Err(Fault::InvalidState);
            }
            self.tables
                .insertion(
                    jillclimb_collection::Owners::Heap(self.owner),
                    id,
                    key,
                    group,
                )?
                .reserved(host, budget)?;
            id
        } else {
            let proto = self.batch.intrinsic(Intrinsic::MapPrototype)?;
            self.tables.map_entry(
                jillclimb_collection::Owners::Heap(self.owner),
                host,
                budget,
                key,
                group,
                |id, meter| {
                    self.batch
                        .insert_object(host, meter, ObjectKind::Collection(id), Some(proto))
                },
            )?
        };
        self.batch.heap.cursor.collections = CollectionOwners::Live;
        self.batch.commit();
        Ok(id)
    }
}

/// Dense own-key results survive guest calls. Issue a cursor only after
/// publication so rolling back a batch cannot reuse the saved array slot.
#[derive(Clone, Copy, Debug)]
pub struct KeyArray {
    arena: HeapIdentity,
    id: ObjectId,
    length: u32,
    next: u32,
}

impl KeyArray {
    pub fn open<H>(heap: &mut Heap<H>, id: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.require_published()?;
        let ObjectKind::Array { length, .. } = heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let arena = heap.identify_cursors()?;
        Ok(Self {
            arena,
            id,
            length,
            next: 0,
        })
    }

    pub const fn length(self) -> u32 {
        self.length
    }

    pub const fn consumed(self) -> u32 {
        self.next
    }

    /// A transaction may read a previously published result.
    pub fn check<H>(&self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        if heap.cursor_owner != Some(self.arena) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Internal results are dense arrays of own data properties. Neither
    /// their prototype nor an iterator is consulted.
    pub fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap, budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        if self.next == self.length() {
            return Ok(None);
        }
        let key = heap
            .find_index(host, budget, self.next)?
            .ok_or(Fault::InvalidState)?;
        let desc = heap
            .own(host, budget, self.id, PropertyKey::String(key))?
            .ok_or(Fault::InvalidState)?;
        let Kind::Data { value, .. } = desc.kind else {
            return Err(Fault::InvalidState);
        };
        heap.check_value(value)?;
        let key = PropertyKey::from_value(value).ok_or(Fault::InvalidState)?;
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Some(key))
    }
}

/// Array iteration captures the position before invoking a length getter.
#[derive(Clone, Copy)]
pub struct ArrayCursor {
    owner: HeapIdentity,
    iterator: ObjectId,
    source: ObjectId,
    position: jillclimb_length::Length,
    kind: ArrayIteration,
}

impl ArrayCursor {
    pub const fn source(self) -> ObjectId {
        self.source
    }

    pub fn check<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.floor.is_some() || heap.cursor_owner != Some(self.owner) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Sample the position again after the observable length read. No
    /// guest call is permitted between this sample and publication.
    pub fn advance<H>(
        self,
        heap: &Heap<H>,
        length: jillclimb_length::Length,
    ) -> Result<ArrayStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        let ObjectKind::ArrayIterator { array, index, kind } = heap.kind(self.iterator)? else {
            return Err(Fault::InvalidState);
        };
        if kind != self.kind || array.is_some_and(|id| id != self.source) {
            return Err(Fault::InvalidState);
        }
        let position = self.position.get();
        let next = if position < length.get() {
            Some(position.checked_add(1).ok_or(Fault::Overflow)?)
        } else {
            None
        };
        Ok(ArrayStep {
            cursor: self,
            expected_array: array,
            expected_index: index,
            next,
        })
    }
}

impl core::fmt::Debug for ArrayCursor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ArrayCursor { .. }")
    }
}

/// The destination, mode and original array cannot be substituted.
#[must_use]
pub struct ArrayStep {
    cursor: ArrayCursor,
    expected_array: Option<ObjectId>,
    expected_index: usize,
    next: Option<usize>,
}

impl ArrayStep {
    fn advance<E>(self, CursorSlot(slot): CursorSlot<'_>) -> Result<(), Fault<E>> {
        let ObjectKind::ArrayIterator { array, index, kind } = slot else {
            return Err(Fault::InvalidState);
        };
        if *kind != self.cursor.kind
            || *array != self.expected_array
            || *index != self.expected_index
        {
            return Err(Fault::InvalidState);
        }
        if let Some(next) = self.next {
            *index = next;
        } else {
            *array = None;
        }
        Ok(())
    }

    pub fn item(&self) -> Option<(ArrayIteration, jillclimb_length::Length)> {
        self.next.map(|_| (self.cursor.kind, self.cursor.position))
    }
}

/// Immutable captures of a new `matchAll` iterator. Only a committed
/// match may finish a live iterator, and only restore imports its status.
#[derive(Clone, Copy)]
pub struct RegExpIteration {
    pub regexp: ObjectId,
    pub input: StringId,
    pub global: bool,
    pub unicode: bool,
}

/// Exclusive cursor access with the live heap and its payer still borrowed.
struct CursorSlot<'a>(&'a mut ObjectKind);

/// One advancement. Keep the table borrowed so even a pending end marker
/// cannot hide a new insertion. The heap can still move its cursor.
#[must_use]
pub struct CollectionStep<'tables> {
    tables: core::marker::PhantomData<&'tables ()>,
    owner: HeapIdentity,
    iterator: ObjectId,
    before: CollectionIterator,
    after: CollectionIterator,
    item: Option<(Value, Value)>,
}

impl CollectionStep<'_> {
    pub const fn iterator(&self) -> ObjectId {
        self.iterator
    }

    pub const fn mode(&self) -> jillclimb_collection::Mode {
        self.before.mode()
    }

    pub const fn item(&self) -> Option<(Value, Value)> {
        self.item
    }
    fn advance<E>(self, CursorSlot(slot): CursorSlot<'_>) -> Result<(), Fault<E>> {
        let ObjectKind::CollectionIterator(cursor) = slot else {
            return Err(Fault::InvalidState);
        };
        if *cursor != self.before {
            return Err(Fault::InvalidState);
        }
        *cursor = self.after;
        Ok(())
    }
}

/// A detached queue walk can consume names, but cannot import a new
/// pending head or visited list. Recheck it after calling guest code.
#[derive(Clone, Copy, Debug)]
pub struct ForInScan {
    origin: HeapIdentity,
    owner: ForInId,
    object: ObjectId,
    visited: Option<ForInKeyId>,
    head: Option<ForInKeyId>,
    pending: Option<ForInKeyId>,
}

impl ForInScan {
    pub fn open<H>(heap: &Heap<H>, owner: ForInId) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // A batch can roll back and reuse the iterator's index.
        if heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let initial = heap.for_in(owner)?;
        if initial.object.is_none() && initial.visited.is_some()
            || initial.pending.is_some() && !initial.visited_after_pending()
        {
            return Err(Fault::InvalidState);
        }
        if let Some(head) = initial.visited {
            heap.for_in_key(owner, head, ForInList::Visited)?;
        }
        let Some(object) = initial.object else {
            return Ok(None);
        };
        Ok(Some(Self {
            origin: heap.cursor_owner.ok_or(Fault::InvalidState)?,
            owner,
            object,
            visited: initial.visited,
            head: initial.pending,
            pending: initial.pending,
        }))
    }

    pub const fn owner(self) -> ForInId {
        self.owner
    }

    pub const fn object(self) -> ObjectId {
        self.object
    }

    pub const fn saved(self) -> ForIn {
        ForIn {
            object: Some(self.object),
            visited: self.visited,
            pending: self.head,
        }
    }

    pub fn check<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.cursor_owner != Some(self.origin) || heap.for_in(self.owner)? != self.saved() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub async fn pop<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        heap.check_payer(budget)?;
        let Some(id) = self.pending else {
            return Ok(None);
        };
        budget.charge_fuel(host, 1).await?;
        let key = heap.for_in_key(self.owner, id, ForInList::Pending)?;
        budget.check(host)?;
        self.pending = key.next;
        Ok(Some(key.name))
    }

    pub fn stage<'a, H>(
        self,
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<ForInBatch<'a, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        heap.check_payer(budget)?;
        if let Some(head) = self.pending {
            heap.for_in_key(self.owner, head, ForInList::Pending)?;
        }
        Ok(ForInBatch {
            host,
            budget,
            batch: heap.batch(),
            scan: self,
            visited: self.visited,
        })
    }
}

/// Only this transaction can add keys or publish the updated lists.
#[must_use]
pub struct ForInBatch<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    batch: Batch<'a, H>,
    scan: ForInScan,
    visited: Option<ForInKeyId>,
}

impl<'a, H: HeapHost> ForInBatch<'a, H> {
    /// Pending names describe one prototype level. Only a fresh queue
    /// may acquire a tail, and it must be sealed before any name is used.
    pub fn queue(self) -> Result<ForInQueue<'a, H>, Fault<H::Error>> {
        if self.has_pending() {
            return Err(Fault::InvalidState);
        }
        Ok(ForInQueue {
            step: self,
            tail: None,
        })
    }

    pub const fn has_pending(&self) -> bool {
        self.scan.pending.is_some()
    }

    pub const fn visited(&self) -> Option<ForInKeyId> {
        self.visited
    }

    /// Read descriptors and retained keys without replacing the admitted meter.
    pub fn read(&mut self) -> (&mut Budget, &Heap<H>) {
        (self.budget, &self.batch)
    }

    pub async fn pop(&mut self) -> Result<Option<StringId>, Fault<H::Error>> {
        self.scan.pop(self.host, self.budget, &self.batch).await
    }

    /// Ordinary own keys are distinct. A cancelled or refused capture
    /// drops the unfinished queue along with its entire transaction.
    pub async fn capture(self, object: ObjectId) -> Result<Self, Fault<H::Error>> {
        let mut queue = self.queue()?;
        let step = &mut queue.step;
        let mut keys = step.batch.own_keys(step.host, step.budget, object)?;
        loop {
            let step = &mut queue.step;
            let Some(key) = keys
                .next_funded(step.host, step.budget, &mut step.batch)
                .await?
            else {
                return Ok(queue.step);
            };
            queue.append(key)?;
        }
    }

    pub fn visit(&mut self, name: StringId) -> Result<(), Fault<H::Error>> {
        self.visited = Some(self.push_key(ForInList::Visited, name, self.visited)?);
        Ok(())
    }

    fn push_key(
        &mut self,
        list: ForInList,
        name: StringId,
        previous: Option<ForInKeyId>,
    ) -> Result<ForInKeyId, Fault<H::Error>> {
        let owner = self.scan.owner;
        self.batch.string(name)?;
        if let Some(id) = previous {
            self.batch.for_in_key(owner, id, list)?;
        }
        let (key, tail) = ForInKey::insert(owner, list, name, previous);
        let cursor = self.batch.heap.cursor;
        let place = self.batch.heap.parked_place()?;
        let id = ForInKeyId(place.index);
        self.batch.heap.push(
            self.host,
            self.budget,
            Entry::ForInKey(key, Proof::default(), place),
        )?;
        if let Some(tail) = tail
            && let Err(error) = self.link(tail, id)
        {
            // A failed tail update must not leave a disconnected key in
            // the pending suffix if the caller retries.
            self.batch.heap.cursor = cursor;
            return Err(error);
        }
        Ok(id)
    }

    fn link(&mut self, tail: ForInKeyId, id: ForInKeyId) -> Result<(), Fault<H::Error>> {
        let Entry::ForInKey(key, ..) = self.batch.heap.slot_mut(offset(tail.0)?)? else {
            return Err(Fault::InvalidState);
        };
        if key.next.is_some() || !key.belongs_to(self.scan.owner, tail, ForInList::Pending) {
            return Err(Fault::InvalidState);
        }
        self.budget.check(self.host)?;
        key.next = Some(id);
        Ok(())
    }

    /// Index just this transaction's names in their vacant restore nodes.
    /// Older visits are already distinct. Look them up without inserting
    /// them or changing any committed slot. Pending and visited names may
    /// overlap on successive prototypes.
    fn distinct(&mut self, list: ForInList, head: ForInKeyId) -> Result<(), Fault<H::Error>> {
        let owner = self.scan.owner;
        let base = self.batch.cursor.slots;
        let end = self.batch.heap.cursor.slots;
        let slots = self
            .batch
            .heap
            .slots
            .write()?
            .get_mut(..end)
            .ok_or(Fault::Capacity)?;
        let mut next = Some(head);
        while let Some(id) = next {
            self.budget.check(self.host)?;
            let index = offset(id.0)?;
            let slot = slots.get(index).ok_or(Fault::InvalidState)?;
            let Entry::ForInKey(key, _, place) = &slot.0 else {
                return Err(Fault::InvalidState);
            };
            place.check(id.0, Some(self.scan.origin))?;
            if !key.belongs_to(owner, id, list) {
                return Err(Fault::InvalidState);
            }
            next = key.next;
            if id == head {
                continue;
            }
            let name = key.name;
            let insert = if index >= base {
                Some(NonZeroU32::new(id.0).ok_or(Fault::InvalidState)?)
            } else {
                None
            };
            let fresh = slots.get_mut(base..).ok_or(Fault::InvalidState)?;
            claim_for_in_name(fresh, base, self.scan.origin, head, name, insert)?;
        }
        Ok(())
    }

    /// A yield adds a visit after every pending key, as required by
    /// snapshot replay. Exhaustion clears both lists together.
    pub fn commit(
        mut self,
        yielded: Option<(ObjectId, StringId)>,
    ) -> Result<Value, Fault<H::Error>> {
        let (state, value) = if let Some((object, name)) = yielded {
            self.batch.object(object)?;
            self.visit(name)?;
            self.distinct(ForInList::Visited, self.visited.ok_or(Fault::InvalidState)?)?;
            let state = ForIn {
                object: Some(object),
                pending: self.scan.pending,
                visited: self.visited,
            };
            (state, Value::String(name))
        } else {
            (ForIn::new(None), Value::Undefined)
        };
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        self.batch.heap.floor = self.batch.floor;
        let Entry::ForIn(current, ..) = self.batch.heap.slot_mut(offset(self.scan.owner.0)?)?
        else {
            return Err(Fault::InvalidState);
        };
        if *current != self.scan.saved() {
            return Err(Fault::InvalidState);
        }
        self.budget.check(self.host)?;
        *current = state;
        self.batch.commit();
        Ok(value)
    }
}

impl<H: HeapHost> Deref for ForInBatch<'_, H> {
    type Target = Heap<H>;

    fn deref(&self) -> &Self::Target {
        &self.batch
    }
}

/// An unpublished level. Only a complete, distinct queue can be consumed.
#[must_use]
pub struct ForInQueue<'a, H: HeapHost> {
    step: ForInBatch<'a, H>,
    tail: Option<ForInKeyId>,
}

impl<'a, H: HeapHost> ForInQueue<'a, H> {
    pub fn read(&mut self) -> (&mut Budget, &Heap<H>) {
        self.step.read()
    }

    pub fn append(&mut self, key: PropertyKey) -> Result<(), Fault<H::Error>> {
        let PropertyKey::String(name) = key else {
            return Ok(());
        };
        let id = self.step.push_key(ForInList::Pending, name, self.tail)?;
        self.step.scan.pending.get_or_insert(id);
        self.tail = Some(id);
        Ok(())
    }

    pub fn finish(mut self) -> Result<ForInBatch<'a, H>, Fault<H::Error>> {
        if let Some(head) = self.step.scan.pending {
            self.step.distinct(ForInList::Pending, head)?;
        }
        self.step.budget.check(self.step.host)?;
        Ok(self.step)
    }
}

/// Global property additions share a private chain head until commit.
/// Declarations must first check lexical conflicts outside this heap.
/// Keep the captured global and replacement slots bound to their heap:
/// commit writes back the saved object, including its extensibility.
#[must_use]
pub struct GlobalBatch<'a, H: HeapHost> {
    batch: Batch<'a, H>,
    id: ObjectId,
    global: Object,
}

impl<H: HeapHost> GlobalBatch<'_, H> {
    /// Intern a declaration name without exposing the heap for other edits.
    pub fn intern_name(
        &mut self,
        host: &H,
        budget: &mut Budget,
        text: EncodedUnits<'_>,
    ) -> Result<StringId, Fault<H::Error>> {
        self.batch.heap.check_payer(budget)?;
        self.batch
            .intern_literal(host, budget, text)
            .map_err(Fault::widen)
    }

    /// Check lexical conflicts against the published global of this batch.
    pub fn published(
        &self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        self.batch
            .own(host, budget, self.id, PropertyKey::String(name))
    }

    /// Add a missing script binding. Ignore any inherited setter.
    pub fn stage_global_var(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        self.declare(host, budget, name, Declaration::Var, false)
    }

    /// Newly created global bindings of a non-strict eval are deletable.
    pub fn stage_eval_var(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        self.declare(host, budget, name, Declaration::Var, true)
    }

    /// Check `CanDeclareGlobalFunction` and prepare a writable own binding.
    /// The prologue must store the closure before evaluating any statements.
    pub fn stage_global_function(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
        deletable: bool,
    ) -> Result<bool, Fault<H::Error>> {
        self.declare(host, budget, name, Declaration::Function, deletable)
    }

    fn declare(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
        kind: Declaration,
        configurable: bool,
    ) -> Result<bool, Fault<H::Error>> {
        self.batch.heap.check_payer(budget)?;
        let heap = &mut *self.batch.heap;
        let key = PropertyKey::String(name);
        let descriptor = Descriptor {
            configurable,
            ..Descriptor::data(Value::Undefined)
        };
        let position = heap.slot_count()?;
        let mut property = Property {
            place: PropertyPlace::published(position, self.global.last())?,
            run_peer: position,
            owner: self.id,
            key,
            stored: Some(Stored::Own(descriptor)),
            links: Links::EMPTY,
        };
        if let Some(current) = heap
            .locate(host, budget, self.id, self.global, key)
            .map_err(Fault::widen)?
        {
            if matches!(kind, Declaration::Var) {
                return Ok(true);
            }
            if !current.descriptor.configurable {
                return Ok(current.descriptor.enumerable
                    && matches!(current.descriptor.kind, Kind::Data { writable: true, .. }));
            }
            // Replacing a configurable global must preserve its position in
            // [[OwnPropertyKeys]]. Reserve one scratch slot pointing to the
            // original property. Rollback discards the entire scratch range.
            property.place = PropertyPlace::Replace(current.index.ok_or(Fault::InvalidState)?);
            let used = heap.cursor.slots;
            let count = heap
                .cursor
                .replacements
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let slot = heap
                .available_slots()?
                .get_mut(used..)
                .and_then(|spare| spare.last_mut())
                .ok_or(Fault::Capacity)?;
            budget.check(host)?;
            slot.0 = Entry::Property(property);
            heap.cursor.replacements = count;
            return Ok(true);
        }
        if !self.global.prototype.extensible() {
            return Ok(false);
        }
        property.links = Property::links(heap.slots()?, self.id, self.global.last(), key, || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        self.global
            .replace_last(heap.push(host, budget, Entry::Property(property))?)?;
        Ok(true)
    }

    pub fn commit(self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        self.batch.heap.check_payer(budget)?;
        let heap = &mut *self.batch.heap;
        let slots = heap.slots.write()?;
        let end = slots
            .len()
            .checked_sub(heap.cursor.replacements)
            .ok_or(Fault::Capacity)?;
        let (slots, updates) = slots.split_at_mut_checked(end).ok_or(Fault::Capacity)?;
        let slots = slots.get_mut(..heap.cursor.slots).ok_or(Fault::Capacity)?;
        let index = offset(self.id.index())?;
        slots
            .get_mut(index)
            .ok_or(Fault::InvalidState)?
            .object_mut(self.id)?;
        for update in updates.iter() {
            budget.charge(host, Resource::Fuel, 2)?;
            update.global_change(slots, self.id)?;
        }
        budget.check(host)?;
        // Apply in declaration order in the same view. No host calls or
        // changes to links, slot tags or descriptor presence occur here.
        for update in updates.iter().rev() {
            let (old, new) = update.global_change(slots, self.id)?;
            if old.configurable {
                *old = new;
            }
        }
        slots.get_mut(index).ok_or(Fault::InvalidState)?.0 = Entry::Object(self.global);
        heap.cursor.replacements = 0;
        self.batch.commit();
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Declaration {
    Var,
    Function,
}

impl HeapSlot {
    fn global_change<'a, E>(
        &self,
        slots: &'a mut [Self],
        id: ObjectId,
    ) -> Result<(&'a mut Descriptor, Descriptor), Fault<E>> {
        let Entry::Property(update) = self.0 else {
            return Err(Fault::InvalidState);
        };
        let PropertyPlace::Replace(target) = update.place else {
            return Err(Fault::InvalidState);
        };
        let index = offset(target)?;
        let Some(Self(Entry::Property(property))) = slots.get_mut(index) else {
            return Err(Fault::InvalidState);
        };
        if !property.place.at(target)
            || property.owner != id
            || update.owner != id
            || property.key != update.key
        {
            return Err(Fault::InvalidState);
        }
        let (Some(Stored::Own(current)), Some(Stored::Own(update))) =
            (&mut property.stored, update.stored)
        else {
            return Err(Fault::InvalidState);
        };
        Ok((current, update))
    }
}

#[derive(Clone, Copy)]
enum CollectionOwners {
    Empty,
    Restored,
    Live,
}

#[derive(Clone, Copy)]
enum BufferOwners {
    Unlinked(u32),
    Live,
}

#[derive(Clone, Copy)]
struct Cursor {
    // Templates cannot export live host services to another heap.
    services: bool,
    owns_tail: bool,
    realm: RealmId,
    last_global: Option<(RealmId, NonZeroU32)>,
    primary_shadow: Option<NonZeroU32>,
    // Earlier objects can be proxy targets or method homes. Keep the
    // boundary after revocation; restore reconstructs it from the links.
    last_capture: Option<ObjectId>,
    slots: usize,
    replacements: usize,
    buffers: BufferOwners,
    collections: CollectionOwners,
    parameters: u32,
    last_parameter: Option<ParameterId>,
    units: usize,
    last_string: Option<StringRoot>,
    roots: StringRoots,
    last_template: Option<u32>,
    last_registration: Option<SymbolId>,
    last_field: Option<u32>,
}

impl Cursor {
    const fn capture(&mut self, id: ObjectId) {
        if let Some(last) = self.last_capture
            && last.index() >= id.index()
        {
            return;
        }
        self.last_capture = Some(id);
    }

    const fn change(&self, proposed: KindWrite) -> KindChange {
        KindChange {
            proposed,
            last_capture: self.last_capture,
        }
    }
}

/// A bound function delegates to its target. Only the linked program
/// can classify a bytecode function.
pub enum ProxyTarget {
    Known(ProxyKind),
    Program { program: u32, function: u32 },
    Bound(ObjectId),
}

impl ProxyTarget {
    const fn of(kind: &ObjectKind) -> Self {
        if let ObjectKind::Function {
            program, function, ..
        } = *kind
        {
            return Self::Program { program, function };
        }
        if let ObjectKind::BoundFunction { target, .. } = *kind {
            return Self::Bound(target);
        }
        if let ObjectKind::Proxy { kind, .. } = *kind {
            return Self::Known(kind);
        }
        if matches!(
            kind,
            ObjectKind::HostMethod {
                constructor: true,
                ..
            }
        ) {
            return Self::Known(ProxyKind::Constructor);
        }
        if let ObjectKind::Builtin(builtin) = *kind
            && builtin.is_constructor()
        {
            return Self::Known(ProxyKind::Constructor);
        }
        Self::Known(if kind.is_callable() {
            ProxyKind::Function
        } else {
            ProxyKind::Object
        })
    }
}

/// Replacements must account for incoming links even inside batches.
#[derive(Clone, Copy)]
struct KindChange {
    proposed: KindWrite,
    last_capture: Option<ObjectId>,
}

/// Only shells may change kind. A handler requires a live capture check
/// or issuance by the batch installing the pair.
#[derive(Clone, Copy)]
enum KindWrite {
    Shell(ShellKind),
    Builtin(Builtin),
    Handler(jillclimb_jobs::Function),
}

#[derive(Clone, Copy)]
enum ShellKind {
    Ordinary,
    Error,
}

impl ShellKind {
    const fn from_kind(kind: ObjectKind) -> Option<Self> {
        if let ObjectKind::Ordinary = kind {
            return Some(Self::Ordinary);
        }
        if let ObjectKind::Error = kind {
            return Some(Self::Error);
        }
        None
    }

    const fn kind(self) -> ObjectKind {
        match self {
            Self::Ordinary => ObjectKind::Ordinary,
            Self::Error => ObjectKind::Error,
        }
    }
}

/// A published Date in the heap where argument conversion began.
#[derive(Clone, Copy, Debug)]
pub struct DateReceiver {
    owner: HeapIdentity,
    id: ObjectId,
}

/// A writable Date on its original heap and payer after coercion.
pub struct DateWrite<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    slot: &'a mut DateValue,
}

impl<H: HeapHost> DateWrite<'_, H> {
    /// Cancellation may arrive after the host lends the slot.
    pub fn set(self, date: DateValue) -> Result<(), Fault<H::Error>> {
        self.budget.check(self.host)?;
        *self.slot = date;
        Ok(())
    }
}

/// Only these primitive slots can survive a pending `ToObject` conversion.
#[derive(Clone, Copy)]
pub enum WrapperData {
    Boolean(bool),
    Number(f64),
    BigInt(jillclimb_value::BigIntId),
    String(StringId),
    Symbol(SymbolId),
}

/// Handle to a private, immutable argument list in one heap.
#[derive(Clone, Copy, Debug)]
pub struct ArgumentList {
    owner: HeapIdentity,
    index: u32,
}

impl ArgumentList {
    fn resolve<E>(self, owner: Option<HeapIdentity>) -> Result<u32, Fault<E>> {
        if Some(self.owner) != owner {
            return Err(Fault::InvalidState);
        }
        Ok(self.index)
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn token(self) -> Value {
        Value::Object(ObjectId::new(self.index))
    }
}

enum Symbol {
    Unique(Option<StringId>),
    Registered(StringId),
}

/// Interned string identities distinguish all supported segmenter profiles.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct SegmentBoundary {
    source: [u32; 3],
    index: usize,
}

impl SegmentBoundary {
    fn read<E>(slots: &[HeapSlot], at: u32) -> Result<Self, Fault<E>> {
        let kind = |id| {
            let Some(HeapSlot(Entry::Object(object))) = slots.get(offset(id)?) else {
                return Err(Fault::InvalidState);
            };
            if object.id.index() != id {
                return Err(Fault::InvalidState);
            }
            Ok(object.kind)
        };
        let ObjectKind::SegmentIterator { segments, index } = kind(at)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Segments { segmenter, input } = kind(segments.index())? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Segmenter {
            locale,
            granularity,
        } = kind(segmenter.index())?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            source: [input.index(), locale.index(), granularity.index()],
            index,
        })
    }
}

/// All unpublished ranges lend a link for sorting by each endpoint.
/// The two monotone scans hash each physical unit at most twice in total,
/// even if every substring overlaps every other one.
#[derive(Clone, Copy)]
struct PendingString {
    id: StringId,
    start: u32,
    end: u32,
    next: u32,
    hash: Digest,
}

impl PendingString {
    const fn new(slot: u32, start: u32, end: u32) -> Self {
        Self {
            id: StringId::new(slot),
            start,
            end,
            next: u32::MAX,
            hash: Digest::EMPTY,
        }
    }

    fn hash_boundaries<H, R>(
        slots: &mut [HeapSlot],
        units: &[u16],
        input: &mut Decoder<'_, H, R>,
        mut covered: Option<usize>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let ends = covered.is_none();
        let position = |s: &Self| if ends { s.end } else { s.start };
        let mut next = jillclimb_index_sort::linked(
            slots,
            |slot| {
                let Entry::Unindexed(span) = &mut slot.0 else {
                    return None;
                };
                Some(&mut span.next)
            },
            |rows, at| {
                let Some(HeapSlot(Entry::Unindexed(span))) = rows.get(offset(at)?) else {
                    return Err(SnapshotError::Invalid);
                };
                Ok(position(span))
            },
            || input.check(),
        )?;
        let mut cursor = 0;
        let mut prefix = Digest::EMPTY;
        while next != u32::MAX {
            input.check()?;
            let Some(HeapSlot(Entry::Unindexed(span))) = slots.get_mut(offset(next)?) else {
                return Err(SnapshotError::Invalid);
            };
            let stop = offset(position(span))?;
            // Before the first view, every string extends the covered prefix.
            // In start order no later span can fill a gap to its left.
            if let Some(frontier) = &mut covered {
                if stop > *frontier {
                    return Err(SnapshotError::Invalid);
                }
                *frontier = (*frontier).max(offset(span.end)?);
            }
            for chunk in units
                .get(cursor..stop)
                .ok_or(SnapshotError::Invalid)?
                .chunks(256)
            {
                input.check()?;
                prefix.extend(chunk);
            }
            cursor = stop;
            span.hash = if ends {
                prefix.suffix(
                    span.hash,
                    span.end
                        .checked_sub(span.start)
                        .ok_or(SnapshotError::Invalid)?,
                )
            } else {
                prefix
            };
            next = span.next;
        }
        Ok(())
    }
}

/// Exact identities for equal-length intervals whose digests collide.
/// Visiting lengths in order lets each doubling reuse the previous ranks.
struct Ranks<'a> {
    current: &'a mut [[u16; 2]],
    next: &'a mut [[u16; 2]],
    order: &'a mut [[u16; 2]],
    width: usize,
    last: usize,
}

impl<'a> Ranks<'a> {
    fn new<E, X>(
        units: &[u16],
        scratch: &'a mut [u16],
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E>
    where
        E: From<Fault<X>>,
    {
        let (words, tail) = scratch.as_chunks_mut::<2>();
        let (current, rest) = words
            .split_at_mut_checked(units.len())
            .ok_or(Fault::Capacity)?;
        let (next, order) = rest
            .split_at_mut_checked(units.len())
            .ok_or(Fault::Capacity)?;
        if !tail.is_empty() || order.len() != units.len() {
            return Err(Fault::Capacity.into());
        }
        for (rank, &unit) in current.iter_mut().zip(units) {
            check()?;
            *rank = [0, unit];
        }
        Ok(Self {
            current,
            next,
            order,
            width: 1,
            last: 0,
        })
    }

    fn pair<E, X>(
        &mut self,
        start: u32,
        end: u32,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<[u32; 2], E>
    where
        E: From<Fault<X>>,
    {
        let start = offset(start)?;
        let end = offset(end)?;
        let len = end.checked_sub(start).ok_or(Fault::InvalidState)?;
        if len == 0 || len < self.last || end > self.current.len() {
            return Err(Fault::InvalidState.into());
        }
        while self.width <= len >> 1 {
            self.double::<E, X>(&mut check)?;
        }
        self.last = len;
        // width <= len < 2 * width, so the two blocks cover the interval.
        let suffix = end.checked_sub(self.width).ok_or(Fault::InvalidState)?;
        Ok([
            rank_value(*self.current.get(start).ok_or(Fault::Capacity)?),
            rank_value(*self.current.get(suffix).ok_or(Fault::Capacity)?),
        ])
    }

    fn double<E, X>(&mut self, mut check: impl FnMut() -> Result<(), E>) -> Result<(), E>
    where
        E: From<Fault<X>>,
    {
        let width = self.width.checked_mul(2).ok_or(Fault::Overflow)?;
        let count = self
            .current
            .len()
            .checked_sub(width)
            .and_then(|n| n.checked_add(1))
            .ok_or(Fault::InvalidState)?;
        let order = self.order.get_mut(..count).ok_or(Fault::Capacity)?;
        for (i, at) in order.iter_mut().enumerate() {
            check()?;
            *at = rank_word(encode(i)?);
        }
        // Two adjacent half-blocks identify a whole block without touching
        // any of its units again. Only complete blocks receive a rank.
        let key = |word| -> Result<_, Fault<X>> {
            let at = offset(rank_value(word))?;
            let middle = at.checked_add(self.width).ok_or(Fault::Overflow)?;
            Ok((
                *self.current.get(at).ok_or(Fault::Capacity)?,
                *self.current.get(middle).ok_or(Fault::Capacity)?,
            ))
        };
        jillclimb_index_sort::sort::<_, _, E, X>(
            order,
            |word| Some(word),
            |a, b| {
                check()?;
                Ok(key(a)?.cmp(&key(b)?))
            },
        )?;
        let mut previous = None;
        let mut rank = [0; 2];
        for (i, &word) in order.iter().enumerate() {
            check()?;
            let current = key(word)?;
            if previous != Some(current) {
                rank = rank_word(encode(i)?);
                previous = Some(current);
            }
            let at = offset(rank_value(word))?;
            *self.next.get_mut(at).ok_or(Fault::Capacity)? = rank;
        }
        core::mem::swap(&mut self.current, &mut self.next);
        self.width = width;
        Ok(())
    }
}

/// A spelling admitted for verbatim JSON output in its owning heap.
#[derive(Clone, Copy)]
pub struct RawJsonId(StringId);

impl RawJsonId {
    pub const fn string(self) -> StringId {
        self.0
    }

    /// A host can rewrite UTF-16 contents in place even when the slot
    /// retained its admission mark. Tie the output proof to this view.
    pub async fn resolve<E>(
        self,
        strings: Strings<'_>,
        work: impl jillclimb_json::Work<Error = Fault<E>>,
    ) -> Result<jillclimb_json::Raw<'_>, Fault<E>> {
        strings.raw_json(self.0).ok_or(Fault::InvalidState)?;
        let units = strings.get(self.0).ok_or(Fault::InvalidState)?;
        pin!(jillclimb_json::raw_with(units, work))
            .await
            .map_err(|error| match error {
                jillclimb_json::ParseError::Syntax(_) => Fault::InvalidState,
                jillclimb_json::ParseError::Interrupted(fault) => fault,
                jillclimb_json::ParseError::Capacity => Fault::Capacity,
                jillclimb_json::ParseError::Overflow => Fault::Overflow,
            })
    }
}

/// Holds the checked spelling and its heap together until publication.
/// A saved string id alone may select different text after rollback.
pub struct RawWrapper<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    source: RawSource<'a>,
}

impl<'a, H: HeapHost> RawWrapper<'a, H> {
    const KEY: &'static str = "rawJSON";
    /// Key, wrapper and property, excluding the spelling itself.
    pub const CAPACITY: (usize, usize) = (3, Self::KEY.len());

    pub const fn inline(heap: &'a mut Heap<H>, raw: jillclimb_json::Raw<'a>) -> Self {
        Self {
            heap,
            source: RawSource::Inline(raw),
        }
    }

    /// Publish the frozen wrapper and its spelling in one transaction.
    pub async fn publish(self, host: &H, budget: &mut Budget) -> Result<ObjectId, Fault<H::Error>> {
        let (mut slots, mut units) = Self::CAPACITY;
        if let RawSource::Inline(raw) = &self.source {
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            units = units
                .checked_add(raw.units().len())
                .ok_or(Fault::Overflow)?;
        }
        pin!(self.heap.reserve(host, budget, slots, units)).await?;
        let mut batch = self.heap.batch();
        let source = match self.source {
            RawSource::Stored(id) => id,
            RawSource::Inline(raw) => batch.intern_raw_json(host, budget, raw)?,
        };
        let strings = batch.strings()?;
        strings
            .raw_json(source.string())
            .ok_or(Fault::InvalidState)?;
        strings.get(source.string()).ok_or(Fault::InvalidState)?;
        let key = batch.intern_str(host, budget, Self::KEY)?;
        let object = batch.insert_object(host, budget, ObjectKind::RawJson, None)?;
        let property = Descriptor {
            configurable: false,
            enumerable: true,
            kind: Kind::Data {
                value: Value::String(source.string()),
                writable: false,
            },
        };
        if !batch.define(
            host,
            budget,
            object,
            PropertyKey::String(key),
            property.into(),
        )? {
            return Err(Fault::InvalidState);
        }
        batch.prevent_extensions(host, budget, object)?;
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }
}

enum RawSource<'a> {
    Stored(RawJsonId),
    Inline(jillclimb_json::Raw<'a>),
}

// Syntax proofs in immutable string slots are never serialized.
// Each restore must prove syntax again from the incoming units.
#[derive(Clone, Copy, Default)]
struct Validation {
    raw_json: Option<jillclimb_json::RawSyntax>,
    patterns: jillclimb_regexp::ValidatedSyntax,
}

/// The source and its cache stay borrowed together across suspension.
/// Immediate units have no cache slot.
struct SpellingEdit<'a> {
    id: StringId,
    units: &'a [u16],
    marks: Option<&'a mut Validation>,
}

impl SpellingEdit<'_> {
    const fn mark_raw(self, raw: jillclimb_json::Raw<'_>) -> RawJsonId {
        if let Some(marks) = self.marks {
            marks.raw_json = Some(raw.syntax());
        }
        RawJsonId(self.id)
    }
}

// A digital search tree over exact record identities. Nodes live in
// unpublished slots; neither allocation nor a serialized index is needed.
#[derive(Clone, Copy, Default)]
struct Proof {
    key: [u32; 3],
    children: [Option<NonZeroU32>; 2],
}

// The link already stores the name and owner. Use that space for a
// restore-only method list without widening every heap slot.
#[derive(Clone, Copy, Default)]
struct PrivateProof {
    children: [Option<NonZeroU32>; 2],
    previous_definition: Option<NonZeroU32>,
    stamped: bool,
}

/// Increasing program IDs prove uniqueness without building an index.
#[derive(Default)]
struct NamespaceOwners {
    last: Option<u32>,
    reordered: bool,
}

impl NamespaceOwners {
    fn note<E, R>(
        &mut self,
        object: &Object,
        external: &impl Fn(ObjectKind) -> Result<(), SnapshotError<E, R>>,
    ) -> Result<(), SnapshotError<E, R>> {
        let ObjectKind::ModuleNamespace { program, .. } = object.kind else {
            return Ok(());
        };
        if object.realm != RealmId::PRIMARY
            || object.prototype.extensible()
            || object.prototype.parent().is_some()
        {
            return Err(SnapshotError::Invalid);
        }
        external(object.kind)?;
        self.reordered |= self
            .last
            .replace(program)
            .is_some_and(|last| last >= program);
        Ok(())
    }
}

#[derive(Default)]
struct Claims {
    root: Option<u32>,
}

impl Claims {
    fn insert<H, R>(
        &mut self,
        heap: &mut Heap<H>,
        input: &mut Decoder<'_, H, R>,
        key: [u32; 3],
        stamp: Option<NonZeroU32>,
    ) -> Result<Proof, SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        self.insert_at(heap, input, encode(heap.cursor.slots)?, key, stamp)
    }

    fn insert_at<H, R>(
        &mut self,
        heap: &mut Heap<H>,
        input: &mut Decoder<'_, H, R>,
        id: u32,
        key: [u32; 3],
        stamp: Option<NonZeroU32>,
    ) -> Result<Proof, SnapshotError<H::Error, R::Error>>
    where
        H: HeapHost,
        R: Reader,
    {
        let proof = Proof {
            key,
            ..Proof::default()
        };
        let Some(mut next) = self.root else {
            self.root = Some(id);
            return Ok(proof);
        };
        // At most one edge per key bit, plus the terminal node.
        let [a, b, c] = key;
        let mut bits = u128::from(a) | (u128::from(b) << 32) | (u128::from(c) << 64);
        for _ in 0..=96 {
            input.check()?;
            let entry = heap.slot_mut(offset(next)?)?;
            let children = if let Entry::Private(link, node) = entry {
                if [link.name.index(), link.owner.index(), 0] == key {
                    // A derived constructor may stamp its own class object
                    // once with the method defined at exactly this slot.
                    if matches!(link.member, Member::Definition(_))
                        && !node.stamped
                        && stamp.is_some_and(|origin| origin.get() == next)
                    {
                        node.stamped = true;
                        return Ok(proof);
                    }
                    return Err(SnapshotError::Invalid);
                }
                &mut node.children
            } else {
                let (Entry::ForInKey(_, node, _)
                | Entry::NamespaceOwner { proof: node, .. }
                | Entry::Template { proof: node, .. }
                | Entry::RegisteredSymbol(.., node)) = entry
                else {
                    return Err(SnapshotError::Invalid);
                };
                if node.key == key {
                    return Err(SnapshotError::Invalid);
                }
                &mut node.children
            };
            let edge = children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            let Some(child) = *edge else {
                // Children always follow an earlier record.
                *edge = Some(NonZeroU32::new(id).ok_or(SnapshotError::Invalid)?);
                return Ok(proof);
            };
            next = child.get();
            bits >>= 1;
        }
        Err(SnapshotError::Invalid)
    }
}

/// Captures, export links and live cells use numeric indices. Each row
/// belongs to this heap incarnation.
#[derive(Clone, Copy)]
struct ParkedPlace {
    owner: HeapIdentity,
    index: u32,
}

impl ParkedPlace {
    fn check<E>(self, index: u32, owner: Option<HeapIdentity>) -> Result<(), Fault<E>> {
        if self.index != index || Some(self.owner) != owner {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ParkedToken {
    place: ParkedPlace,
    claimed: bool,
}

impl ParkedToken {
    const fn new(place: ParkedPlace) -> Self {
        Self {
            place,
            claimed: false,
        }
    }
}

#[derive(Clone, Copy)]
enum SelectedProperty {
    Include(Partial),
    Skip,
}

#[derive(Clone, Copy, Default)]
enum Entry {
    #[default]
    Empty,
    // Only permitted in temporary storage, never in the serialized heap.
    NamespaceOwner {
        proof: Proof,
        id: ObjectId,
        prototype: Prototype,
        state: ObjectState,
        last: Option<NonZeroU32>,
        private: Option<NonZeroU32>,
    },
    Visits(Visits),
    Pending(FrameKey, Option<SelectedProperty>),
    Ranked(FrameKey<(Rank, PropertyKey)>),
    Indexed {
        key: FrameKey,
        children: [Option<NonZeroUsize>; 2],
        matched: bool,
    },
    VacantRoot(RootVacancy<HeapIdentity>),
    Root(u32),
    Realm(GlobalLink<HeapIdentity>),
    // LegacyArguments, Reflect.apply, BigInt.asIntN and Math.max.
    CompactRoots([Option<u32>; 4]),
    BoundReceiver {
        place: ParkedPlace,
        receiver: Value,
        base: ObjectId,
    },
    BoundArgument(ParkedPlace, Value),
    JointItem(JointItem, [Option<NonZeroU32>; 2], ParkedPlace),
    Argument {
        token: ParkedToken,
        count: u32,
        item: Option<(u32, Value)>,
    },
    RegExpHead(NonZeroU32, jillclimb_regexp_record::Head),
    RegExpTail(NonZeroU32, jillclimb_regexp_record::Tail),
    DurationTail(NonZeroU32, [f64; 7]),
    FinalizationCell {
        arena: HeapIdentity,
        link: RegistrationLink,
        cell: Cell,
    },
    Unindexed(PendingString),
    String {
        slot: u32,
        start: u32,
        end: u32,
        index: Index,
        validated: Validation,
    },
    Symbol(SymbolId, Option<StringId>),
    WellKnown {
        name: WellKnownSymbol,
        id: SymbolId,
        description: StringId,
    },
    RegisteredSymbol(SymbolId, StringId, Option<SymbolId>, Proof),
    Resource {
        arena: HeapIdentity,
        link: RegistrationLink,
        action: Action,
    },
    Template {
        slot: NonZeroU32,
        site: TemplateSite,
        value: ObjectId,
        previous: Option<u32>,
        proof: Proof,
    },
    Object(Object),
    Property(Property),
    Namespace(ParkedPlace, jillclimb_namespace::Export),
    Parameter(ParameterCell),
    ClassField(FieldLink),
    Private(StoredLink, PrivateProof),
    Export(ParkedPlace, ExportCell),
    ForIn(ForIn, Option<ForInKeyId>, ParkedToken),
    ForInKey(ForInKey, Proof, ParkedPlace),
}

#[derive(Clone, Copy)]
enum ServiceUpdate {
    Set(Option<ExtensionId>),
    Claim(ExtensionId),
}

/// Initial promise state has no caller-selected destination or queue links.
#[derive(Clone, Copy, Debug)]
pub enum FreshPromise {
    Pending,
    Completed(Result<(), Value>),
}

/// The claimed promise, its single resolver and the source outcome.
pub type DisposalSettlement = (
    jillclimb_jobs::Promise,
    jillclimb_jobs::Resolver,
    jillclimb_jobs::Settlement,
);

/// The issuing heap and the unreleased iterator disposal result.
#[derive(Clone, Copy, Debug)]
pub struct DisposalKey {
    heap: HeapIdentity,
    id: ObjectId,
}

impl DisposalKey {
    pub const fn promise(self) -> ObjectId {
        self.id
    }
}

#[derive(Clone, Copy)]
enum NewObject {
    Promise(FreshPromise),
    Disposal,
    Executor,
    ImportShell,
    ImportMeta,
    Kind(ObjectKind),
    Bound(HostCallable, ExtensionId),
}

impl NewObject {
    /// Resolve identity-bearing fields separately from prototype lookup and
    /// publication to keep their temporary storage off the module job stack.
    fn place(
        self,
        id: ObjectId,
        prototype: &mut Prototype,
    ) -> Result<(ObjectKind, ObjectState), Fault<Infallible>> {
        Ok(match self {
            Self::Promise(initial) => {
                use jillclimb_jobs::Promise;
                let promise = match initial {
                    FreshPromise::Pending => Promise::new(id).0,
                    FreshPromise::Completed(result) => Promise::completed(id, result),
                };
                (ObjectKind::Promise(promise), ObjectState::Checked(None))
            }
            Self::Disposal => (
                ObjectKind::Promise(jillclimb_jobs::Promise::unpublished_disposal(id)),
                ObjectState::Checked(None),
            ),
            Self::Executor => (
                ObjectKind::PromiseFunction(jillclimb_jobs::Function::Executor {
                    id,
                    capture: jillclimb_jobs::Capture::Empty,
                }),
                ObjectState::Checked(None),
            ),
            Self::ImportShell => {
                prototype.flags_mut().role = ObjectRole::ImportShell;
                (ObjectKind::Ordinary, ObjectState::Checked(None))
            }
            Self::ImportMeta => {
                prototype.flags_mut().role = ObjectRole::ImportMeta;
                (ObjectKind::Ordinary, ObjectState::Checked(None))
            }
            Self::Kind(
                kind @ ObjectKind::JointIterator(JointIterator {
                    kind: JointKind::Zip(_) | JointKind::Keyed(_),
                    count,
                    ..
                }),
            ) => (kind, ObjectState::Zip(NonZeroU32::new(count))),
            // Decoded records additionally carry a destination and may
            // not transfer a live queue or wait registration to this heap.
            Self::Kind(ObjectKind::Promise(promise))
                if promise.id() != id || promise.waiter().is_some() || promise.linked() =>
            {
                return Err(Fault::InvalidState);
            }
            Self::Kind(kind) => (kind, ObjectState::Checked(None)),
            Self::Bound(brand, service) => (
                ObjectKind::host_function(brand),
                ObjectState::Granted(service),
            ),
        })
    }
}

/// A new list entry selects its own owner and predecessor. Appending it
/// cannot replay the unrelated fields of an earlier object observation.
enum Append<'a> {
    Private(Link),
    Property {
        property: Property,
        target: PropertyTarget<'a>,
    },
}

impl Append<'_> {
    const fn owner(&self) -> ObjectId {
        match self {
            Self::Private(link) => link.owner,
            Self::Property { property, .. } => property.owner,
        }
    }

    fn link(self, owner: &mut Object, head: NonZeroU32) -> Result<Entry, Fault<Infallible>> {
        match self {
            Self::Private(link) => {
                if owner.private != link.previous
                    || (matches!(link.member, Member::Definition(_))
                        && owner.prototype.flags().methods_shared)
                {
                    return Err(Fault::InvalidState);
                }
                owner.private = Some(head);
                Ok(Entry::Private(
                    StoredLink::new(link, head),
                    PrivateProof::default(),
                ))
            }
            Self::Property { property, target } => {
                if owner.last() != property.previous() || !owner.prototype.extensible() {
                    return Err(Fault::InvalidState);
                }
                target.apply(&mut owner.kind)?;
                owner.last = Some(head);
                Ok(Entry::Property(property))
            }
        }
    }
}

/// Host storage may change between preparing the link and borrowing the
/// array for publication. A length update is valid only for that old
/// writable array. Other links preserve the indexed layout.
enum PropertyTarget<'a> {
    Current(IndexLayout<'a>),
    Extend { length: u32, index: ArrayIndex },
}

impl PropertyTarget<'_> {
    fn apply(self, kind: &mut ObjectKind) -> Result<(), Fault<Infallible>> {
        match self {
            Self::Current(expected) => {
                if expected != IndexLayout::of(kind) {
                    return Err(Fault::InvalidState);
                }
            }
            Self::Extend { length: old, index } => {
                let ObjectKind::Array {
                    length,
                    writable: true,
                } = kind
                else {
                    return Err(Fault::InvalidState);
                };
                if *length != old || index.get() < old {
                    return Err(Fault::InvalidState);
                }
                *length = index.required_length();
            }
        }
        Ok(())
    }
}

/// Compare only the fields that govern indexed properties. Comparing
/// arbitrary object payloads on this path exhausts small native stacks.
#[derive(PartialEq)]
enum IndexLayout<'a> {
    Array(u32, bool),
    Arguments(bool),
    String(StringId),
    TypedArray(ObjectId, &'a jillclimb_typed_array::TypedArray),
    Other(core::mem::Discriminant<ObjectKind>),
}

impl<'a> IndexLayout<'a> {
    const fn of(kind: &'a ObjectKind) -> Self {
        match kind {
            ObjectKind::Array { length, writable } => Self::Array(*length, *writable),
            ObjectKind::Arguments { mapped } => Self::Arguments(*mapped),
            ObjectKind::String(id) => Self::String(*id),
            ObjectKind::TypedArray { buffer, view } => Self::TypedArray(*buffer, view),
            ObjectKind::Ordinary
            | ObjectKind::ModuleNamespace { .. }
            | ObjectKind::Builtin(_)
            | ObjectKind::HostFunction(..)
            | ObjectKind::HostMethod { .. }
            | ObjectKind::ArrayIterator { .. }
            | ObjectKind::AsyncFromSync { .. }
            | ObjectKind::WrappedIterator { .. }
            | ObjectKind::IteratorHelper(_)
            | ObjectKind::IteratorUnwrap(_)
            | ObjectKind::IteratorReject(_)
            | ObjectKind::JointIterator(_)
            | ObjectKind::Function { .. }
            | ObjectKind::BoundFunction { .. }
            | ObjectKind::Proxy { .. }
            | ObjectKind::ProxyRevoker(_)
            | ObjectKind::Boolean(_)
            | ObjectKind::Number(_)
            | ObjectKind::BigInt(_)
            | ObjectKind::Symbol(_)
            | ObjectKind::StringIterator { .. }
            | ObjectKind::Date(_)
            | ObjectKind::DisposableStack(_)
            | ObjectKind::Temporal(_)
            | ObjectKind::Duration(_)
            | ObjectKind::DurationFormat(_)
            | ObjectKind::RegExp { .. }
            | ObjectKind::RegExpStringIterator { .. }
            | ObjectKind::Collection(_)
            | ObjectKind::CollectionIterator(_)
            | ObjectKind::WeakRef(_)
            | ObjectKind::FinalizationRegistry { .. }
            | ObjectKind::ArrayBuffer(_)
            | ObjectKind::DataView { .. }
            | ObjectKind::DisplayNames(_)
            | ObjectKind::Intl { .. }
            | ObjectKind::Locale(_)
            | ObjectKind::DateTimeFormat { .. }
            | ObjectKind::NumberFormat { .. }
            | ObjectKind::Collator { .. }
            | ObjectKind::PluralRules(_)
            | ObjectKind::RelativeTimeFormat(_)
            | ObjectKind::FormatFunction(_)
            | ObjectKind::ListFormat(_)
            | ObjectKind::Segmenter { .. }
            | ObjectKind::Segments { .. }
            | ObjectKind::SegmentIterator { .. }
            | ObjectKind::RawJson
            | ObjectKind::Error
            | ObjectKind::Await { .. }
            | ObjectKind::Generator(_)
            | ObjectKind::AsyncGenerator(_)
            | ObjectKind::Promise(_)
            | ObjectKind::PromiseFunction(_) => Self::Other(core::mem::discriminant(kind)),
        }
    }
}

/// An accepted `ArraySetLength` descriptor belongs to the same array and
/// property chain. A non-configurable index can raise its final length.
struct ArrayLengthChange {
    id: ObjectId,
    last: Option<u32>,
    old: u32,
    was_writable: bool,
    length: u32,
    writable: bool,
}

impl ArrayLengthChange {
    fn parse<E>(
        id: ObjectId,
        object: &Object,
        mut descriptor: Partial,
    ) -> Result<Option<Self>, Fault<E>> {
        if object.id != id {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::Array {
            length: old,
            writable,
        } = object.kind
        else {
            return Err(Fault::InvalidState);
        };
        let mut length = old;
        if let Change::Data { value, .. } = &mut descriptor.change {
            let Value::Number(number) = *value else {
                return Err(Fault::Unsupported);
            };
            length = jillclimb_length::array_length(number).ok_or(Fault::InvalidState)?;
            // Canonicalize -0 before comparing an immutable length.
            *value = Value::Number(f64::from(length));
        }
        let current = length_descriptor(old, writable);
        let Some(updated) =
            descriptor.apply(Some(current), object.prototype.extensible(), |a, b| {
                Ok(a.same_value(b))
            })?
        else {
            return Ok(None);
        };
        let Kind::Data {
            writable: write, ..
        } = updated.kind
        else {
            return Err(Fault::InvalidState);
        };
        Ok(Some(Self {
            id,
            last: object.last(),
            old,
            was_writable: writable,
            length,
            writable: write,
        }))
    }

    /// Host write storage may differ from the observation used by the
    /// descriptor check. Retain only the two admitted fields for commit.
    fn prepare<E>(self, live: &mut Object) -> Result<impl FnOnce() + '_, Fault<E>> {
        if live.id != self.id || live.last() != self.last {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::Array { length, writable } = &mut live.kind else {
            return Err(Fault::InvalidState);
        };
        if *length != self.old || *writable != self.was_writable {
            return Err(Fault::InvalidState);
        }
        Ok(move || {
            *length = self.length;
            *writable = self.writable;
        })
    }
}

impl Entry {
    fn trace(
        &mut self,
        id: u32,
        dest: u32,
        gc: &mut Gc<'_>,
        owner: Option<HeapIdentity>,
        global: Option<(RealmId, NonZeroU32)>,
    ) -> GcResult {
        match self {
            Self::Empty
            | Self::Pending(..)
            | Self::Indexed { .. }
            | Self::NamespaceOwner { .. }
            | Self::Visits(_)
            | Self::Ranked(_)
            | Self::Unindexed(_) => {
                return Err(Fault::InvalidState);
            }
            Self::VacantRoot(vacancy) => vacancy.check(owner, id)?,
            Self::Root(link) => *link = gc.index(Space::Heap, *link)?,
            Self::CompactRoots(links) => {
                for link in links {
                    trace_slot(gc, link)?;
                }
            }
            Self::Realm(link) => {
                let (_, mut scope) = link.resolve(owner, global, id)?;
                trace_nonzero(gc, Space::Environment, &mut scope)?;
                let realm = RealmId::new(dest.checked_add(1).ok_or(Fault::Overflow)?);
                *link = GlobalLink::committed(owner.ok_or(Fault::InvalidState)?, realm, scope);
            }
            Self::BoundArgument(_, value) => *value = gc.value(*value)?,
            Self::BoundReceiver { receiver, base, .. } => {
                *receiver = gc.value(*receiver)?;
                *base = gc.object(*base)?;
            }
            Self::JointItem(item, ..) => {
                item.object = gc.object(item.object)?;
                trace_object(gc, &mut item.method)?;
                if let Some(key) = &mut item.key {
                    *key = gc.key(*key)?;
                }
                item.padding = gc.value(item.padding)?;
            }
            Self::Argument { item, .. } => {
                if let Some((list, value)) = item {
                    *list = gc.index(Space::Heap, *list)?;
                    *value = gc.value(*value)?;
                }
            }
            Self::RegExpHead(_, head) => *head = head.traced(gc)?,
            Self::RegExpTail(..) | Self::DurationTail(..) => {}
            Self::String { slot, .. } => *slot = dest,
            Self::FinalizationCell { link, cell, .. } => {
                trace_registration(gc, link, dest)?;
                match cell {
                    Cell::Registered { holding, token } => {
                        let mut target = holding.target();
                        target.gc(gc)?;
                        *holding = Holding::new(target, gc.value(holding.held())?)
                            .ok_or(Fault::InvalidState)?;
                        if let Some(token) = token {
                            token.gc(gc)?;
                        }
                    }
                    Cell::Removed(token) => token.gc(gc)?,
                }
            }
            Self::Symbol(id, name) => {
                *id = SymbolId::new(dest);
                if let Some(name) = name {
                    *name = gc.string(*name)?;
                }
            }
            Self::WellKnown {
                id,
                description: name,
                ..
            }
            | Self::RegisteredSymbol(id, name, ..) => {
                *id = SymbolId::new(dest);
                *name = gc.string(*name)?;
            }
            Self::Resource { link, action, .. } => {
                let mut registration = *link;
                trace_registration(gc, &mut registration, dest)?;
                *action = action.traced(gc)?;
                *link = registration;
            }
            Self::Template { site, value, .. } => {
                site.program = gc.index(Space::Program, site.program)?;
                *value = gc.object(*value)?;
            }
            Self::Object(object) => {
                let following = if let ObjectKind::BoundFunction { count, .. } = object.kind {
                    count.checked_add(1).ok_or(Fault::Overflow)?
                } else if let ObjectKind::JointIterator(joint) = object.kind {
                    joint.count
                } else {
                    u32::from(matches!(object.kind, ObjectKind::Duration(_)))
                };
                for i in 1..=following {
                    gc.index(Space::Heap, id.checked_add(i).ok_or(Fault::Overflow)?)?;
                }
                object.kind.gc(gc, |queue, gc| queue.0.gc(gc))?;
                if object.realm != RealmId::PRIMARY {
                    object.realm = RealmId::new(gc.index(Space::Heap, object.realm.index())?);
                }
                if let ObjectState::Checked(Some(link)) = &mut object.state {
                    trace_nonzero(gc, Space::Heap, link)?;
                }
                if let Prototype::Parent(parent, _) = &mut object.prototype {
                    *parent = gc.object(*parent)?;
                }
                if let Some(link) = &mut object.private {
                    trace_nonzero(gc, Space::Heap, link)?;
                }
            }
            Self::Property(p) => {
                p.owner = gc.object(p.owner)?;
                p.key = gc.key(p.key)?;
                if let Some(Stored::Mapped { id: param, .. }) = &mut p.stored {
                    *param = ParameterId::new(gc.index(Space::Heap, param.index())?)
                        .ok_or(Fault::InvalidState)?;
                }
                if let Some(Stored::Own(desc)) = &mut p.stored {
                    match &mut desc.kind {
                        Kind::Data { value, .. } => *value = gc.value(*value)?,
                        Kind::Accessor { get, set } => {
                            trace_object(gc, get)?;
                            trace_object(gc, set)?;
                        }
                    }
                }
            }
            Self::Namespace(_, row) => {
                row.owner = gc.object(row.owner)?;
                row.name = gc.string(row.name)?;
                trace_slot(gc, &mut row.next)?;
                match &mut row.target {
                    NamespaceTarget::Cell(id) => {
                        *id = ExportId::new(gc.index(Space::Heap, id.index())?)
                            .ok_or(Fault::InvalidState)?
                    }
                    NamespaceTarget::Namespace(id) => *id = gc.object(*id)?,
                }
            }
            Self::Parameter(cell) => {
                cell.read(id)?;
                cell.id = ParameterId::new(dest).ok_or(Fault::InvalidState)?;
                let param = &mut cell.record;
                param.property = gc.index(Space::Heap, param.property)?;
                param.scope = gc.index(Space::Environment, param.scope)?;
                param.value = gc.value(param.value)?;
            }
            Self::ClassField(link) => {
                link.field.class = gc.object(link.field.class)?;
                link.field.key = gc.key(link.field.key)?;
                link.field.initializer = gc.object(link.field.initializer)?;
            }
            Self::Private(stored, _) => {
                let mut link = **stored;
                link.owner = gc.object(link.owner)?;
                link.name = PrivateId::new(gc.index(Space::Environment, link.name.index())?)
                    .ok_or(Fault::InvalidState)?;
                if let Some(prev) = &mut link.previous {
                    trace_nonzero(gc, Space::Heap, prev)?;
                }
                match &mut link.member {
                    Member::Instance(definition) => trace_nonzero(gc, Space::Heap, definition)?,
                    Member::Own(PrivateElement::Field(value)) => *value = gc.value(*value)?,
                    Member::Own(PrivateElement::Functions(functions))
                    | Member::Definition(functions) => match functions {
                        PrivateFunctions::Single(
                            PrivateDeclaration::Method(method)
                            | PrivateDeclaration::Get(method)
                            | PrivateDeclaration::Set(method),
                        ) => *method = gc.object(*method)?,
                        PrivateFunctions::Pair(pair) => {
                            let get = gc.object(pair.getter())?;
                            let set = gc.object(pair.setter())?;
                            *functions = PrivateFunctions::accessors(Some(get), Some(set))
                                .ok_or(Fault::InvalidState)?;
                        }
                    },
                }
                *stored = StoredLink::new(link, NonZeroU32::new(dest).ok_or(Fault::InvalidState)?);
            }
            Self::Export(_, cell) => {
                if cell.id.index() != id {
                    return Err(Fault::InvalidState);
                }
                cell.id = ExportId::new(dest).ok_or(Fault::InvalidState)?;
                trace_nonzero(gc, Space::Environment, &mut cell.owner)?;
                if let Some(value) = &mut cell.value {
                    *value = gc.value(*value)?;
                }
            }
            Self::ForIn(state, tail, _) => {
                trace_object(gc, &mut state.object)?;
                // read_for_in_key uses the tail only while linking the
                // restored queue. It can name a since-consumed key.
                *tail = None;
                for key in [&mut state.pending, &mut state.visited]
                    .into_iter()
                    .flatten()
                {
                    key.0 = gc.index(Space::Heap, key.0)?;
                }
            }
            Self::ForInKey(key, ..) => {
                key.relocate_owner(ForInId(gc.index(Space::Heap, key.owner().0)?));
                key.name = gc.string(key.name)?;
                if let Some(next) = &mut key.next {
                    next.0 = gc.index(Space::Heap, next.0)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Object {
    realm: RealmId,
    kind: ObjectKind,
    prototype: Prototype,
    state: ObjectState,
    id: ObjectId,
    last: Option<NonZeroU32>,
    private: Option<NonZeroU32>,
}

impl Object {
    /// Root ownership is reconstructed from the realm table during restore.
    fn claim_original(&mut self, realm: RealmId, name: Intrinsic) -> Option<&Self> {
        if self.realm != realm
            || self.prototype.flags().role != ObjectRole::Unclaimed
            || (matches!(self.kind, ObjectKind::Intl { .. }) && name != Intrinsic::Intl)
            || matches!(self.kind, ObjectKind::Await { .. })
            || (name == Intrinsic::ObjectPrototype && self.prototype.parent().is_some())
        {
            return None;
        }
        self.prototype.flags_mut().role = ObjectRole::Original(name);
        Some(self)
    }

    /// History always belongs to the original constructor in this realm.
    fn check_history<E>(
        &self,
        realm: RealmId,
        ctor: ObjectId,
        head: NonZeroU32,
        tail: NonZeroU32,
    ) -> Result<(), Fault<E>> {
        if !matches!(
            self.kind,
            ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor))
        ) || self.realm != realm
            || self.id != ctor
            || ctor.index().checked_add(1) != Some(head.get())
            || head.get().checked_add(1) != Some(tail.get())
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn check_function<E>(&self, owner: Option<HeapIdentity>) -> Result<(), Fault<E>> {
        if !self.kind.check_place(owner.map(|owner| owner.0)) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn service<E>(&self, id: ObjectId) -> Result<Option<ExtensionId>, Fault<E>> {
        if self.id != id || !matches!(self.kind, ObjectKind::HostFunction(..)) {
            return Err(Fault::InvalidState);
        }
        match self.state {
            ObjectState::Granted(service) | ObjectState::Resolved(service) => Ok(Some(service)),
            ObjectState::Checked(None) | ObjectState::Withdrawn => Ok(None),
            ObjectState::Checked(Some(_))
            | ObjectState::Zip(_)
            | ObjectState::VisitingZip(_)
            | ObjectState::UncheckedZip(_)
            | ObjectState::SegmentLink(_)
            | ObjectState::Callback(_)
            | ObjectState::Unchecked(_)
            | ObjectState::Visiting(_)
            | ObjectState::Revoked => Err(Fault::InvalidState),
        }
    }

    fn require_import_shell<E>(&self) -> Result<(), Fault<E>> {
        if self.prototype.flags().role != ObjectRole::ImportShell
            || self.kind != ObjectKind::Ordinary
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    const fn publish_import(&mut self, promise: jillclimb_jobs::Promise) {
        self.kind = ObjectKind::Promise(promise);
        self.prototype.flags_mut().role = ObjectRole::Unclaimed;
    }

    /// Check the actual writable slot before publishing related effects.
    /// Only the admitted replacement can be installed through this borrow.
    fn change_kind<E>(&mut self, change: KindChange) -> Result<(), Fault<E>> {
        let KindChange {
            proposed,
            last_capture,
        } = change;
        let current = ShellKind::from_kind(self.kind).ok_or(Fault::InvalidState)?;
        let proposed = match proposed {
            KindWrite::Shell(kind) => kind.kind(),
            KindWrite::Builtin(builtin) => ObjectKind::Builtin(builtin),
            KindWrite::Handler(function) if matches!(current, ShellKind::Ordinary) => {
                ObjectKind::PromiseFunction(function)
            }
            KindWrite::Handler(_) => return Err(Fault::InvalidState),
        };
        // A published original never changes callability.
        match self.prototype.flags().role {
            ObjectRole::Unclaimed => {}
            ObjectRole::Original(_)
                if matches!(
                    (self.kind, proposed),
                    (ObjectKind::Ordinary, ObjectKind::Ordinary)
                ) => {}
            ObjectRole::Original(_) | ObjectRole::ImportMeta | ObjectRole::ImportShell => {
                return Err(Fault::InvalidState);
            }
        }
        // A captured ordinary home must stay ordinary.
        let captured = last_capture.is_some_and(|last| self.id.index() <= last.index());
        if captured
            && matches!(current, ShellKind::Ordinary)
            && !matches!(proposed, ObjectKind::Ordinary)
        {
            return Err(Fault::InvalidState);
        }
        // A proxy can also capture an Error shell. Neither shell is callable.
        if captured && proposed.is_callable() {
            return Err(Fault::InvalidState);
        }
        self.kind = proposed;
        Ok(())
    }

    const fn cell_head<E>(&self) -> Result<Option<NonZeroU32>, Fault<E>> {
        match self.state {
            ObjectState::Unchecked(head) | ObjectState::Checked(head) => Ok(head),
            ObjectState::Granted(_)
            | ObjectState::Resolved(_)
            | ObjectState::Withdrawn
            | ObjectState::Visiting(_)
            | ObjectState::Zip(_)
            | ObjectState::VisitingZip(_)
            | ObjectState::UncheckedZip(_)
            | ObjectState::SegmentLink(_)
            | ObjectState::Callback(_)
            | ObjectState::Revoked => Err(Fault::InvalidState),
        }
    }

    /// Registry, disposable and namespace cells follow their owner.
    /// Copying the kind never copies this link.
    fn prepend_cell<E>(&mut self, index: u32) -> Result<Option<u32>, Fault<E>> {
        let index = NonZeroU32::new(index).ok_or(Fault::InvalidState)?;
        if self.prototype.flags().role == ObjectRole::ImportMeta {
            return Err(Fault::InvalidState);
        }
        let (ObjectState::Unchecked(head) | ObjectState::Checked(head)) = &mut self.state else {
            return Err(Fault::InvalidState);
        };
        Ok(head.replace(index).map(NonZeroU32::get))
    }

    /// A property always follows its owner, so its slot cannot be zero.
    fn replace_last<E>(&mut self, slot: u32) -> Result<Option<u32>, Fault<E>> {
        let slot = NonZeroU32::new(slot).ok_or(Fault::InvalidState)?;
        Ok(self.last.replace(slot).map(NonZeroU32::get))
    }

    fn last(&self) -> Option<u32> {
        self.last.map(NonZeroU32::get)
    }

    /// A synchronous heap operation cannot bypass a proxy's traps.
    const fn require_ordinary_methods<E>(&self) -> Result<(), Fault<E>> {
        if matches!(self.kind, ObjectKind::Proxy { .. }) {
            return Err(Fault::Unsupported);
        }
        Ok(())
    }

    /// Enumerating or changing integrity needs the actual buffer witness
    /// when this object's indexed elements live outside the ordinary heap.
    const fn check_ordinary_elements<E>(&self) -> Result<(), Fault<E>> {
        if matches!(self.kind, ObjectKind::TypedArray { .. }) {
            return Err(Fault::Unsupported);
        }
        self.require_ordinary_methods()
    }
}

/// Ordinary prototypes become fixed on preventing extensions. Keep the
/// extensibility flag beside the optional parent so the private registration
/// link does not enlarge every metered heap slot.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Prototype {
    Null(ObjectFlags),
    Parent(ObjectId, ObjectFlags),
}

impl Prototype {
    const fn new(parent: Option<ObjectId>, extensible: bool) -> Self {
        let flags = ObjectFlags {
            extensible,
            methods_shared: false,
            role: ObjectRole::Unclaimed,
        };
        let mut slot = Self::Null(flags);
        slot.set_parent(parent);
        slot
    }

    const fn parent(self) -> Option<ObjectId> {
        match self {
            Self::Null(_) => None,
            Self::Parent(id, _) => Some(id),
        }
    }

    const fn set_parent(&mut self, parent: Option<ObjectId>) {
        let flags = self.flags();
        *self = match parent {
            Some(id) => Self::Parent(id, flags),
            None => Self::Null(flags),
        };
    }

    const fn flags(self) -> ObjectFlags {
        match self {
            Self::Null(flags) | Self::Parent(_, flags) => flags,
        }
    }

    const fn flags_mut(&mut self) -> &mut ObjectFlags {
        match self {
            Self::Null(flags) | Self::Parent(_, flags) => flags,
        }
    }

    const fn extensible(self) -> bool {
        self.flags().extensible
    }

    const fn prevent_extensions(&mut self) {
        self.flags_mut().extensible = false;
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ObjectFlags {
    role: ObjectRole,
    extensible: bool,
    // Each stamped instance must capture the entire list of definitions.
    // Restore derives this bit from the checked brand groups.
    methods_shared: bool,
}

/// Realm and program tables retain disjoint identities. Restore reconstructs
/// these links from the tables, including for ordinary bootstrap placeholders.
#[derive(Clone, Copy, Eq, PartialEq)]
enum ObjectRole {
    Unclaimed,
    Original(Intrinsic),
    ImportMeta,
    // A conversion may suspend, but the unpublished Promise and its
    // permission to enqueue a load never pass through a snapshot.
    ImportShell,
}

// Registries, disposable stacks and namespaces retain their heads through
// validation. Segment iterators, proxies and bound functions have no such
// heads, so restore scratch shares that space. Object identity stays live
// in every phase without increasing the metered size of a slot.
#[derive(Clone, Copy, Eq, PartialEq)]
enum ObjectState {
    // Only the live slot can carry a service. Never serialize this authority.
    Granted(ExtensionId),
    // A resolver authorized this selector, but a paired service still
    // has to consume its restored handle before adopting the binding.
    Resolved(ExtensionId),
    // A revoked grant is not an unused slot from a fresh restore.
    Withdrawn,
    SegmentLink(u32),
    // None means exhausted or unable to yield due to a non-callable next.
    // The owner alone tracks live zip inputs. Restore derives the count
    // from checked captures and carries it through prototype validation.
    UncheckedZip(Option<NonZeroU32>),
    VisitingZip(Option<NonZeroU32>),
    Zip(Option<NonZeroU32>),
    Callback(RealmId),
    Unchecked(Option<NonZeroU32>),
    Visiting(Option<NonZeroU32>),
    Checked(Option<NonZeroU32>),
    Revoked,
}

#[derive(Clone, Copy)]
struct Property {
    place: PropertyPlace,
    owner: ObjectId,
    key: PropertyKey,
    stored: Option<Stored>,
    links: Links,
    /// Endpoints of a `PropertyRun` point to one another. Interior
    /// tombstones are never consulted.
    run_peer: u32,
}

/// Global replacement scratch rows target a descriptor but cannot join a property chain.
#[derive(Clone, Copy, Eq, PartialEq)]
enum PropertyPlace {
    Slot(NonZeroU32, Option<NonZeroU32>),
    Replace(u32),
}

impl PropertyPlace {
    fn published<E>(index: u32, previous: Option<u32>) -> Result<Self, Fault<E>> {
        let index = NonZeroU32::new(index).ok_or(Fault::InvalidState)?;
        let previous = match previous {
            Some(pos) => Some(NonZeroU32::new(pos).ok_or(Fault::InvalidState)?),
            None => None,
        };
        Ok(Self::Slot(index, previous))
    }

    const fn at(self, index: u32) -> bool {
        matches!(self, Self::Slot(pos, _) if pos.get() == index)
    }
}

/// Mapped arguments indices are writable data properties. The parameter
/// cell is their only value until deletion, freezing or redefinition.
#[derive(Clone, Copy)]
enum Stored {
    Own(Descriptor),
    Mapped {
        id: ParameterId,
        configurable: bool,
        enumerable: bool,
    },
}

/// In insertion order, group each live property with the consecutive deleted
/// rows after it. The owner stands in for a live row before the oldest
/// property, so even a list with no live keys has a run.
///
/// The first row of the final run is the newest live property. Inserting
/// into a deleted row in that run preserves order. Linking just the two
/// endpoints makes delete (join) and reuse (split) independent of the number
/// of holes. Appending adds a singleton, leaving the old prefix intact.
struct PropertyRun {
    first: u32,
    last: u32,
}

impl PropertyRun {
    /// Call only at a run boundary — the list head or just before a live row.
    fn ending_at<E>(slots: &[HeapSlot], owner: ObjectId, last: u32) -> Result<Self, Fault<E>> {
        if last == owner.index() {
            return Ok(Self { first: last, last });
        }
        let end = Property::at(slots, owner, last)?;
        let first = end.run_peer;
        if first > last || end.stored.is_some() != (first == last) {
            return Err(Fault::InvalidState);
        }
        if first != owner.index() && first != last {
            let start = Property::at(slots, owner, first)?;
            if start.run_peer != last || start.stored.is_none() {
                return Err(Fault::InvalidState);
            }
        }
        Ok(Self { first, last })
    }

    /// Split before a deleted row so it can become live.
    fn split_before<E>(
        self,
        slots: &[HeapSlot],
        owner: ObjectId,
        index: u32,
        p: &Property,
    ) -> Result<Option<[Self; 2]>, Fault<E>> {
        if p.stored.is_some() || index > self.last {
            return Err(Fault::InvalidState);
        }
        if index < self.first {
            return Ok(None);
        }
        let prev = p.previous_or_owner();
        if prev < self.first
            || (prev != self.first && Property::at(slots, owner, prev)?.stored.is_some())
        {
            return Err(Fault::InvalidState);
        }
        Ok(Some([
            Self { last: prev, ..self },
            Self {
                first: index,
                ..self
            },
        ]))
    }

    /// Preflight checked both endpoints in this writable view. Publication
    /// changes neither slot positions nor tags.
    fn link<E>(self, slots: &mut [HeapSlot], owner: ObjectId) -> Result<(), Fault<E>> {
        if self.first != owner.index() && self.first != self.last {
            Property::at_mut(slots, self.first)?.run_peer = self.last;
        }
        if self.last != owner.index() {
            Property::at_mut(slots, self.last)?.run_peer = self.first;
        }
        Ok(())
    }
}

/// Borrow only the writable fields of an existing property. A mapped
/// transition retains the matching cell from the same host view.
enum PropertyUpdate<'a> {
    Own(&'a mut Descriptor),
    Mapped(&'a mut Stored, ParameterId, &'a mut Value),
}

impl<'a> PropertyUpdate<'a> {
    fn resolve<E>(
        slots: &'a mut [HeapSlot],
        owner: ObjectId,
        key: PropertyKey,
        index: u32,
        arena: Option<HeapIdentity>,
    ) -> Result<Self, Fault<E>> {
        // Cells follow their property. The remaining live suffix excludes
        // every slot below the property's transaction floor.
        let suffix = slots.get_mut(offset(index)?..).ok_or(Fault::InvalidState)?;
        let Some((HeapSlot(Entry::Property(property)), tail)) = suffix.split_first_mut() else {
            return Err(Fault::InvalidState);
        };
        property.previous_for(owner, index)?;
        if property.key != key {
            return Err(Fault::InvalidState);
        }
        let stored = property.stored.as_mut().ok_or(Fault::InvalidState)?;
        let id = match stored {
            Stored::Own(descriptor) => return Ok(Self::Own(descriptor)),
            Stored::Mapped { id, .. } => *id,
        };
        let distance = id
            .index()
            .checked_sub(index)
            .and_then(|n| n.checked_sub(1))
            .ok_or(Fault::InvalidState)?;
        let Some(HeapSlot(Entry::Parameter(cell))) = tail.get_mut(offset(distance)?) else {
            return Err(Fault::InvalidState);
        };
        cell.check(id.index(), arena)?;
        if cell.record.property != index {
            return Err(Fault::InvalidState);
        }
        Ok(Self::Mapped(stored, id, cell.value_mut(id)?))
    }

    /// Compound operations have a single property slot and cannot edit a mapped cell.
    fn own_value<E>(
        slot: &'a mut HeapSlot,
        owner: ObjectId,
        key: PropertyKey,
        index: u32,
    ) -> Result<&'a mut Value, Fault<E>> {
        let Entry::Property(property) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        property.previous_for(owner, index)?;
        if property.key != key {
            return Err(Fault::InvalidState);
        }
        let Some(Stored::Own(descriptor)) = &mut property.stored else {
            return Err(Fault::InvalidState);
        };
        Self::Own(descriptor).value()
    }

    /// A set can only change the live writable value, never its attributes or links.
    const fn value<E>(self) -> Result<&'a mut Value, Fault<E>> {
        match self {
            Self::Own(Descriptor {
                kind:
                    Kind::Data {
                        value,
                        writable: true,
                    },
                ..
            })
            | Self::Mapped(_, _, value) => Ok(value),
            Self::Own(_) => Err(Fault::InvalidState),
        }
    }

    /// Only the writable view can grant a redefinition or supply omitted
    /// attributes. Keep that exact view borrowed through the last host check.
    fn redefinition(self, proposal: Partial) -> Option<impl FnOnce() + 'a> {
        let current = match &self {
            Self::Own(current) => **current,
            Self::Mapped(stored, _, value) => {
                let Stored::Mapped {
                    configurable,
                    enumerable,
                    ..
                } = **stored
                else {
                    return None;
                };
                Descriptor {
                    configurable,
                    enumerable,
                    kind: Kind::Data {
                        value: **value,
                        writable: true,
                    },
                }
            }
        };
        let descriptor = redefine(proposal, current)?;
        // A redefinition writes through even if it detaches the cell (§10.4.4).
        Some(move || match self {
            Self::Own(current) => *current = descriptor,
            Self::Mapped(stored, id, current) => {
                *stored = match descriptor.kind {
                    Kind::Data { value, writable } => {
                        *current = value;
                        if writable {
                            Stored::Mapped {
                                id,
                                configurable: descriptor.configurable,
                                enumerable: descriptor.enumerable,
                            }
                        } else {
                            Stored::Own(descriptor)
                        }
                    }
                    Kind::Accessor { .. } => Stored::Own(descriptor),
                };
            }
        })
    }
}

#[derive(Clone, Copy)]
struct Located {
    index: Option<u32>,
    descriptor: Descriptor,
}

/// The first property or intercepting object on a prototype chain.
/// A proxy requires its internal method even after revocation. An
/// indexed property requires a fresh witness for the current buffer.
#[derive(Clone, Copy, Debug)]
pub enum Selection {
    Absent,
    /// Namespace [[Set]] rejects every write, including absent names.
    Namespace(PropertyRead),
    Own(Descriptor),
    Proxy(ObjectId),
    Indexed(ObjectId, jillclimb_typed_index::Index),
}

impl Selection {
    const fn ordinary<E>(self) -> Result<Option<Descriptor>, Fault<E>> {
        match self {
            Self::Absent => Ok(None),
            Self::Own(property) => Ok(Some(property)),
            Self::Namespace(property) => property.ordinary(),
            Self::Proxy(_) | Self::Indexed(..) => Err(Fault::Unsupported),
        }
    }
}

/// Keep the admitted spelling for the entire walk. A later host view
/// of the same key could name a different virtual property.
#[derive(Clone, Copy)]
enum Name<'a> {
    String(Option<StringId>, &'a [u16]),
    Symbol(SymbolId),
}

#[derive(Clone, Copy)]
enum PropertySource {
    Absent,
    Stored(PropertyKey),
    Virtual(Descriptor),
    Indexed(jillclimb_typed_index::Index),
}

impl<'a> Name<'a> {
    fn known<H>(heap: &'a Heap<H>, key: PropertyKey) -> Result<Self, Fault<Infallible>>
    where
        H: HeapHost,
    {
        match key {
            PropertyKey::String(id) => {
                let units = heap.string_view()?.get(id).ok_or(Fault::InvalidState)?;
                Ok(Self::String(Some(id), units))
            }
            PropertyKey::Symbol(id) => {
                heap.read_symbol(id)?;
                Ok(Self::Symbol(id))
            }
        }
    }

    fn probe<H>(self, heap: &Heap<H>, kind: ObjectKind) -> Result<PropertySource, Fault<Infallible>>
    where
        H: HeapHost,
    {
        let (key, units) = match self {
            Self::String(key, units) => (key, units),
            Self::Symbol(id) => return Ok(PropertySource::Stored(PropertyKey::Symbol(id))),
        };
        // An integer-indexed name requires a current buffer witness, even
        // when the numeric index is invalid or out of bounds.
        if matches!(kind, ObjectKind::TypedArray { .. })
            && let Some(index) = jillclimb_typed_index::classify(units)?
        {
            return Ok(PropertySource::Indexed(index));
        }
        // ArraySetLength and snapshot import exclude live own indices
        // at or above length. Inherited indices may still exist.
        if let ObjectKind::Array { length, .. } = kind
            && array_index(units).is_some_and(|index| index.get() >= length)
        {
            return Ok(PropertySource::Absent);
        }
        if let Some(descriptor) = heap.virtual_property(kind, units)? {
            return Ok(PropertySource::Virtual(descriptor));
        }
        Ok(match key {
            Some(id) => PropertySource::Stored(PropertyKey::String(id)),
            None => PropertySource::Absent,
        })
    }

    fn read_own<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
        object: Object,
    ) -> Result<PropertyRead, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let (ObjectKind::ModuleNamespace { .. }, Self::String(Some(key), _)) =
            (object.kind, self)
        {
            return heap.read_export(host, budget, id, object, key);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        object.require_ordinary_methods()?;
        let candidate = self.probe(heap, object.kind).map_err(Fault::widen)?;
        Ok(
            match heap
                .locate_candidate(host, budget, id, object, candidate)
                .map_err(Fault::widen)?
            {
                Some(property) => PropertyRead::Present(property.descriptor),
                None => PropertyRead::Absent,
            },
        )
    }

    fn select<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut id: ObjectId,
    ) -> Result<Selection, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Ordinary prototypes are acyclic up to the first proxy. A
        // longer walk must have revisited a slot, even with unlimited fuel.
        let mut remaining = heap.cursor.slots;
        loop {
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            let object = heap.object(id)?;
            if matches!(object.kind, ObjectKind::Proxy { .. }) {
                budget.charge(host, Resource::Fuel, 1)?;
                return Ok(Selection::Proxy(id));
            }
            if matches!(object.kind, ObjectKind::ModuleNamespace { .. }) {
                let property = self.read_own(host, budget, heap, id, object)?;
                budget.check(host)?;
                return Ok(Selection::Namespace(property));
            }
            budget.charge(host, Resource::Fuel, 1)?;
            let candidate = self.probe(heap, object.kind).map_err(Fault::widen)?;
            if let PropertySource::Indexed(index) = candidate {
                budget.check(host)?;
                return Ok(Selection::Indexed(id, index));
            }
            // Non-indexed typed array names also perform an ordinary lookup.
            if matches!(
                (object.kind, self),
                (ObjectKind::TypedArray { .. }, Self::String(..))
            ) {
                budget.charge(host, Resource::Fuel, 1)?;
            }
            let own = heap
                .locate_candidate(host, budget, id, object, candidate)
                .map_err(Fault::widen)?
                .map(|property| property.descriptor);
            budget.check(host)?;
            if let Some(descriptor) = own {
                return Ok(Selection::Own(descriptor));
            }
            let Some(parent) = object.prototype.parent() else {
                return Ok(Selection::Absent);
            };
            id = parent;
        }
    }
}

/// Checked snapshot capacities and live prefixes. Each acquired host view
/// must still match its capacity throughout decoding.
struct HeapHeader {
    slots: usize,
    units: usize,
    slot_count: usize,
    unit_count: usize,
}

impl HeapHeader {
    fn read<H, R>(
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let slots = offset(input.named_u32("slot_capacity")?)?;
        let units = offset(input.named_u32("utf16_capacity")?)?;
        let slot_count = offset(input.named_u32("slot_count")?)?;
        let unit_count = offset(input.named_u32("utf16_count")?)?;
        if slots > offset(jillclimb_string_unit::BASE)? || slot_count > slots || unit_count > units
        {
            return Err(SnapshotError::Invalid);
        }
        let minimum = unit_count
            .checked_mul(2)
            .and_then(|n| n.checked_add(slot_count))
            .ok_or(SnapshotError::Invalid)?;
        input.require_remaining(minimum)?;
        let header = Self {
            slots,
            units,
            slot_count,
            unit_count,
        };
        let bytes = byte_size(slots, units)?;
        input.require_memory(budget, bytes)?;
        budget.growth::<u8, _>(0, bytes, usize::MAX)?;
        Ok(header)
    }
}

struct Replacement<H: HeapHost> {
    slots: Bound<H::HeapSlots, HeapSlot>,
    units: Bound<H::StringUnits, u16>,
}

enum Arena {
    Slots,
    Units,
}

/// A zero count retains that buffer. Only replaced buffers contribute
/// to the old charge released after both replacements are ready.
struct GrowthPlan {
    old_bytes: usize,
    slots: usize,
    units: usize,
}

#[derive(Default)]
struct Growth {
    old: usize,
    minimum: usize,
    next: usize,
}

impl Growth {
    fn new<T>(
        budget: &mut Budget,
        old: usize,
        used: usize,
        additional: usize,
        bound: u32,
    ) -> Result<Self, Fault<Infallible>> {
        if used > old {
            return Err(Fault::Capacity);
        }
        let minimum = used.checked_add(additional).ok_or(Fault::Overflow)?;
        if minimum <= old {
            return Ok(Self::default());
        }
        let next = budget.growth::<T, _>(old, minimum, offset(bound)?)?;
        Ok(Self { old, minimum, next })
    }
}

/// The outcome of checking or applying a namespace integrity level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamespaceIntegrity {
    Satisfied,
    Rejected,
    Uninitialized,
}

/// ECMA-262 integrity levels for own properties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Integrity {
    Sealed,
    Frozen,
}

impl<H: HeapHost> Heap<H> {
    /// Seal, freeze and integrity queries inspect exports in key order.
    /// A freeze fails at the first writable export, before reading later ones.
    pub fn namespace_integrity(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        level: Integrity,
    ) -> Result<NamespaceIntegrity, Fault<H::Error>> {
        let object = self.object(id)?;
        let mut exports = object.cell_head()?.map(NonZeroU32::get);
        let ObjectKind::ModuleNamespace { .. } = object.kind else {
            return Err(Fault::InvalidState);
        };
        while let Some(index) = exports {
            budget.charge(host, Resource::Fuel, 1)?;
            let entry = self.namespace_entry(id, index)?;
            if self.namespace_value(entry.target)?.is_none() {
                return Ok(NamespaceIntegrity::Uninitialized);
            }
            if level == Integrity::Frozen {
                return Ok(NamespaceIntegrity::Rejected);
            }
            exports = entry.next;
        }
        budget.check(host)?;
        Ok(NamespaceIntegrity::Satisfied)
    }

    /// Test all own properties, including non-enumerable properties and symbols.
    /// String indices and their length already satisfy both integrity levels.
    pub fn test_integrity(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        level: Integrity,
    ) -> Result<bool, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object(id)?;
        object.check_ordinary_elements()?;
        if matches!(object.kind, ObjectKind::ModuleNamespace { .. }) {
            return match self.namespace_integrity(host, budget, id, level)? {
                NamespaceIntegrity::Uninitialized => Err(Fault::Unsupported),
                NamespaceIntegrity::Satisfied => Ok(true),
                NamespaceIntegrity::Rejected => Ok(false),
            };
        }
        let frozen = level == Integrity::Frozen;
        if object.prototype.extensible()
            || frozen && matches!(object.kind, ObjectKind::Array { writable: true, .. })
        {
            return Ok(false);
        }
        let mut next = object.last();
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            if !self.check_integrity(id, index, frozen, &mut next)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn check_integrity(
        &self,
        id: ObjectId,
        index: u32,
        frozen: bool,
        next: &mut Option<u32>,
    ) -> Result<bool, Fault<H::Error>> {
        let Entry::Property(property) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        *next = property.previous_for(id, index)?;
        let (configurable, writable) = match property.stored {
            Some(Stored::Own(d)) => (
                d.configurable,
                matches!(d.kind, Kind::Data { writable: true, .. }),
            ),
            Some(Stored::Mapped { configurable, .. }) => (configurable, true),
            None => return Ok(true),
        };
        if configurable || frozen && writable {
            return Ok(false);
        }
        Ok(true)
    }

    /// Seal or freeze ordinary own properties without invoking accessors.
    /// Check and charge the entire update before modifying the first property.
    pub fn set_integrity(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        level: Integrity,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let start = offset(id.index())?;
        self.writable(start)?;
        if matches!(self.kind(id)?, ObjectKind::ModuleNamespace { .. }) {
            return if self.namespace_integrity(host, budget, id, level)?
                == NamespaceIntegrity::Satisfied
            {
                Ok(())
            } else {
                Err(Fault::Unsupported)
            };
        }
        let slots = self.slots.write()?;
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let mut object = *slots
            .get_mut(start)
            .ok_or(Fault::InvalidState)?
            .object_mut(id)?;
        object.check_ordinary_elements()?;
        let mut next = object.last();
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 2)?;
            let Entry::Property(property) = slots.get(offset(index)?).ok_or(Fault::InvalidState)?.0
            else {
                return Err(Fault::InvalidState);
            };
            property.descriptor(slots, index, self.cursor_owner)?;
            next = property.previous_for(id, index)?;
        }
        budget.check(host)?;
        // Commit in the same storage view. No list links or slot kinds change
        // during this pass, and no host calls occur after the first write.
        let frozen = level == Integrity::Frozen;
        let mut next = object.last();
        while let Some(index) = next {
            let pos = offset(index)?;
            let Entry::Property(mut property) = slots.get(pos).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            if frozen {
                property.stored = property
                    .descriptor(slots, index, self.cursor_owner)?
                    .map(Stored::Own);
            }
            match &mut property.stored {
                Some(Stored::Mapped { configurable, .. }) => *configurable = false,
                Some(Stored::Own(descriptor)) => {
                    descriptor.configurable = false;
                    if frozen && let Kind::Data { writable, .. } = &mut descriptor.kind {
                        *writable = false;
                    }
                }
                None => {}
            }
            next = property.previous();
            slots.get_mut(pos).ok_or(Fault::InvalidState)?.0 = Entry::Property(property);
        }
        object.prototype.prevent_extensions();
        if frozen && let ObjectKind::Array { writable, .. } = &mut object.kind {
            *writable = false;
        }
        slots.get_mut(start).ok_or(Fault::InvalidState)?.0 = Entry::Object(object);
        Ok(())
    }
}

impl Property {
    fn previous_or_owner(&self) -> u32 {
        self.previous().unwrap_or_else(|| self.owner.index())
    }

    /// Only used for rows already checked in this slice.
    fn at_mut<E>(slots: &mut [HeapSlot], index: u32) -> Result<&mut Self, Fault<E>> {
        match slots.get_mut(offset(index)?) {
            Some(HeapSlot(Entry::Property(p))) => Ok(p),
            _ => Err(Fault::InvalidState),
        }
    }

    /// Restore and collection visit rows oldest first.
    fn rebuild_run<E>(&mut self, slots: &mut [HeapSlot], index: u32) -> Result<(), Fault<E>> {
        if self.stored.is_some() {
            self.run_peer = index;
        } else {
            let last = self.previous_or_owner();
            let first = PropertyRun::ending_at(slots, self.owner, last)?.first;
            if first != self.owner.index() {
                Self::at_mut(slots, first)?.run_peer = index;
            }
            self.run_peer = first;
        }
        Ok(())
    }

    /// Array indices enumerate numerically. After a shrink, reuse the
    /// deleted suffix only if its links place the new index first
    /// in a reverse insertion order preview. On a miss, leave this new
    /// property ready to append.
    fn grow_index(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        slots: &mut [HeapSlot],
        units: &[u16],
        length: u32,
        expected: ArrayIndex,
    ) -> Result<bool, Fault<Infallible>> {
        let mut visit = || budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault);
        self.links = Self::links(slots, self.owner, self.previous(), self.key, &mut visit)?;
        // The longest prefix skips only other keys. Follow collisions and
        // saturated links in the same checked view used to build the index.
        let first = match self.links.next(self.key, self.key, self.previous()) {
            Ok(first) => first,
            Err(InvalidLink) => return Err(Fault::InvalidState),
        };
        let Some((index, found)) = Self::find(slots, self.owner, first, self.key, |_| true, visit)?
        else {
            return Ok(false);
        };
        if found.array_index(slots, units)? != Some(expected) {
            return Err(Fault::InvalidState);
        }
        let head = self.previous().ok_or(Fault::InvalidState)?;
        let run = PropertyRun::ending_at(slots, self.owner, head)?;
        let split = run.split_before(slots, self.owner, index, found)?;
        let array = slots
            .get_mut(offset(self.owner.index())?)
            .ok_or(Fault::InvalidState)?
            .object_mut(self.owner)?;
        if array.last() != self.previous()
            || !array.prototype.extensible()
            || !matches!(array.kind, ObjectKind::Array { length: old, writable: true } if old == length)
        {
            return Err(Fault::InvalidState);
        }
        let Some(runs) = split else {
            return Ok(false);
        };
        // All endpoints follow the writable owner and were checked in
        // this view. No host access or slot tag changes follow the poll.
        budget.poll(host).map_err(Stop::fault)?;
        array.kind = ObjectKind::Array {
            length: expected.required_length(),
            writable: true,
        };
        Self::at_mut(slots, index)?.stored = self.stored;
        for run in runs {
            run.link(slots, self.owner)?;
        }
        Ok(true)
    }

    // Construct only from already-checked records belonging to this owner.
    // On rollback the original list head and all its links remain valid.
    fn links<E, F>(
        slots: &[HeapSlot],
        owner: ObjectId,
        last: Option<u32>,
        key: PropertyKey,
        mut work: impl FnMut() -> Result<(), F>,
    ) -> Result<Links, F>
    where
        F: From<Fault<E>>,
    {
        let mut step = Links::prepend(key, last);
        loop {
            let builder = match step {
                ControlFlow::Break(links) => return Ok(links),
                ControlFlow::Continue(builder) => builder,
            };
            work()?;
            let p = Self::at::<E>(slots, owner, builder.index())?;
            step = match builder.visit(p.key, p.previous(), p.links) {
                Ok(step) => step,
                Err(InvalidLink) => return Err(Fault::InvalidState.into()),
            };
        }
    }

    fn search<E, F>(
        slots: &[HeapSlot],
        owner: ObjectId,
        next: Option<u32>,
        key: PropertyKey,
        work: impl FnMut() -> Result<(), F>,
    ) -> Result<Option<(u32, &Self)>, F>
    where
        F: From<Fault<E>>,
    {
        Self::find(slots, owner, next, key, |p| p.stored.is_some(), work)
    }

    fn find<E, F>(
        slots: &[HeapSlot],
        owner: ObjectId,
        mut next: Option<u32>,
        key: PropertyKey,
        accept: impl Fn(&Self) -> bool,
        mut work: impl FnMut() -> Result<(), F>,
    ) -> Result<Option<(u32, &Self)>, F>
    where
        F: From<Fault<E>>,
    {
        while let Some(index) = next {
            work()?;
            let p = Self::at::<E>(slots, owner, index)?;
            if p.key == key && accept(p) {
                return Ok(Some((index, p)));
            }
            next = match p.links.next(key, p.key, p.previous()) {
                Ok(next) => next,
                Err(InvalidLink) => return Err(Fault::InvalidState.into()),
            };
        }
        Ok(None)
    }

    fn at<E>(slots: &[HeapSlot], owner: ObjectId, index: u32) -> Result<&Self, Fault<E>> {
        let Some(HeapSlot(Entry::Property(p))) = slots.get(offset(index)?) else {
            return Err(Fault::InvalidState);
        };
        p.previous_for(owner, index)?;
        Ok(p)
    }

    const fn parameter(&self) -> Option<ParameterId> {
        match self.stored {
            Some(Stored::Mapped { id, .. }) => Some(id),
            Some(Stored::Own(_)) | None => None,
        }
    }

    fn descriptor<E>(
        &self,
        slots: &[HeapSlot],
        index: u32,
        arena: Option<HeapIdentity>,
    ) -> Result<Option<Descriptor>, Fault<E>> {
        Ok(match self.stored {
            None => None,
            Some(Stored::Own(d)) => Some(d),
            Some(Stored::Mapped {
                id,
                configurable,
                enumerable,
            }) => Some(Descriptor {
                configurable,
                enumerable,
                kind: Kind::Data {
                    value: {
                        let cell = parameter(slots, id, arena)?;
                        if cell.property != index {
                            return Err(Fault::InvalidState);
                        }
                        cell.value
                    },
                    writable: true,
                },
            }),
        })
    }

    fn array_index<E>(
        &self,
        slots: &[HeapSlot],
        units: &[u16],
    ) -> Result<Option<ArrayIndex>, Fault<E>> {
        let PropertyKey::String(id) = self.key else {
            return Ok(None);
        };
        let text = Strings::get_in(slots, units, id).ok_or(Fault::InvalidState)?;
        Ok(array_index(text))
    }

    const fn previous(&self) -> Option<u32> {
        match self.place {
            PropertyPlace::Slot(_, Some(pos)) => Some(pos.get()),
            PropertyPlace::Slot(_, None) | PropertyPlace::Replace(_) => None,
        }
    }

    /// A class home must stay tied to this exact object across restore.
    const fn fixed_object(&self) -> Option<ObjectId> {
        if let Some(Stored::Own(Descriptor {
            configurable: false,
            enumerable: false,
            kind:
                Kind::Data {
                    value: Value::Object(target),
                    writable: false,
                },
        })) = self.stored
        {
            Some(target)
        } else {
            None
        }
    }

    /// All records follow their owner in storage and point strictly backward.
    fn previous_for<E>(&self, owner: ObjectId, index: u32) -> Result<Option<u32>, Fault<E>> {
        if !self.place.at(index)
            || self.owner != owner
            || index <= owner.index()
            || self.previous().is_some_and(|p| p >= index)
        {
            return Err(Fault::InvalidState);
        }
        Ok(self.previous())
    }
}

/// One lexical write. The heap stays exclusively borrowed while the
/// environment examines the binding kind and temporal dead zone.
pub struct ExportEdit<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    id: ExportId,
    owner: NonZeroU32,
    initialized: bool,
}

impl<H: HeapHost> ExportEdit<'_, H> {
    pub const fn initialized(&self) -> bool {
        self.initialized
    }

    pub fn set(self, host: &H, budget: &mut Budget, value: Value) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.check_value(value)?;
        let Entry::Export(_, cell) = self.heap.slot_mut(offset(self.id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        // The host supplies a separate writable slice. A previous read
        // cannot establish the identity or initialization state of this row.
        if cell.id != self.id
            || cell.owner != self.owner
            || cell.value.is_some() != self.initialized
        {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        cell.value = Some(value);
        Ok(())
    }
}

/// The snapshot order determines the slot identity on restore.
#[derive(Clone, Copy)]
struct ExportCell {
    id: ExportId,
    owner: NonZeroU32,
    value: Option<Value>,
}

impl ExportCell {
    fn new(index: u32, owner: u32, value: Option<Value>) -> Option<Self> {
        Some(Self {
            id: ExportId::new(index)?,
            owner: NonZeroU32::new(owner)?,
            value,
        })
    }

    const fn at<E>(self, index: u32) -> Result<Self, Fault<E>> {
        if self.id.index() != index {
            return Err(Fault::InvalidState);
        }
        Ok(self)
    }

    const fn owned_by<E>(self, owner: u32) -> Result<Self, Fault<E>> {
        if self.owner.get() != owner {
            return Err(Fault::InvalidState);
        }
        Ok(self)
    }
}

/// A closure can address a cell after deletion or freezing has detached
/// the property. Retain its slot identity independently of that link.
#[derive(Clone, Copy)]
struct ParameterCell {
    alias: Option<Alias>,
    arena: HeapIdentity,
    id: ParameterId,
    record: Parameter,
}

impl ParameterCell {
    fn check<E>(&self, index: u32, owner: Option<HeapIdentity>) -> Result<(), Fault<E>> {
        self.read(index)?;
        if Some(self.arena) != owner {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    const fn read<E>(&self, index: u32) -> Result<&Parameter, Fault<E>> {
        if self.id.index() != index {
            return Err(Fault::InvalidState);
        }
        Ok(&self.record)
    }

    fn value_mut<E>(&mut self, id: ParameterId) -> Result<&mut Value, Fault<E>> {
        self.read(id.index())?;
        Ok(&mut self.record.value)
    }
}

/// Each child points to a provisional name checked earlier on the same
/// host loan. One bit per edge bounds the search for any input order.
fn claim_for_in_name<E>(
    fresh: &mut [HeapSlot],
    base: usize,
    owner: HeapIdentity,
    mut parent: ForInKeyId,
    name: StringId,
    insert: Option<NonZeroU32>,
) -> Result<(), Fault<E>> {
    let mut bits = name.index();
    for _ in 0..=u32::BITS {
        let index = offset(parent.0)?
            .checked_sub(base)
            .ok_or(Fault::InvalidState)?;
        let slot = fresh.get_mut(index).ok_or(Fault::InvalidState)?;
        let Entry::ForInKey(key, proof, place) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        place.check(parent.0, Some(owner))?;
        if key.name == name {
            return Err(Fault::InvalidState);
        }
        let edge = proof
            .children
            .get_mut(usize::from(bits & 1 != 0))
            .ok_or(Fault::InvalidState)?;
        let Some(child) = *edge else {
            *edge = insert;
            return Ok(());
        };
        parent = ForInKeyId(child.get());
        bits >>= 1;
    }
    Err(Fault::InvalidState)
}

fn trace_registration(gc: &mut Gc<'_>, link: &mut RegistrationLink, dest: u32) -> GcResult {
    let owner = gc.object(link.owner())?;
    let mut previous = link.previous();
    if let Some(id) = &mut previous {
        trace_nonzero(gc, Space::Heap, id)?;
    }
    *link = RegistrationLink::new(owner, dest, previous)?;
    Ok(())
}

fn trace_object(gc: &mut Gc<'_>, id: &mut Option<ObjectId>) -> GcResult {
    if let Some(id) = id {
        *id = gc.object(*id)?;
    }
    Ok(())
}

fn trace_slot(gc: &mut Gc<'_>, id: &mut Option<u32>) -> GcResult {
    if let Some(id) = id {
        *id = gc.index(Space::Heap, *id)?;
    }
    Ok(())
}

fn trace_nonzero(gc: &mut Gc<'_>, space: Space, id: &mut NonZeroU32) -> GcResult {
    *id = NonZeroU32::new(gc.index(space, id.get())?).ok_or(Fault::InvalidState)?;
    Ok(())
}

/// String IDs follow insertion order, but substrings may share arbitrary
/// ranges. Pack the union in physical order so the copy never overwrites a
/// future source and shared prefixes never need extra space.
fn compact_strings(
    slots: &mut [HeapSlot],
    units: &mut [u16],
    cursor: &mut Cursor,
    owner: Option<&HeapIdentity>,
    gc: &mut Gc<'_>,
) -> GcResult {
    let mut next = sorted_spans(slots, || gc.check())?;
    let mut read = 0u32;
    let mut written = 0u32;
    while next != u32::MAX {
        gc.check()?;
        let Entry::String {
            start, end, slot, ..
        } = &mut slots.get_mut(offset(next)?).ok_or(Fault::Capacity)?.0
        else {
            return Err(Fault::InvalidState);
        };
        next = core::mem::replace(slot, next);
        read = read.max(*start);
        let removed = read.checked_sub(written).ok_or(Fault::InvalidState)?;
        if removed == 0 {
            read = read.max(*end);
            written = read;
            continue;
        }
        while read < *end {
            gc.check()?;
            let value = *units.get(offset(read)?).ok_or(Fault::InvalidState)?;
            *units.get_mut(offset(written)?).ok_or(Fault::InvalidState)? = value;
            read = read.checked_add(1).ok_or(Fault::Overflow)?;
            written = written.checked_add(1).ok_or(Fault::Overflow)?;
        }
        *start = start.checked_sub(removed).ok_or(Fault::InvalidState)?;
        *end = end.checked_sub(removed).ok_or(Fault::InvalidState)?;
    }
    cursor.units = offset(written)?;
    let mut frontier = 0;
    for i in 0..slots.len() {
        gc.check()?;
        let (prefix, rest) = slots.split_at_mut_checked(i).ok_or(Fault::Capacity)?;
        let Some(HeapSlot(Entry::String {
            start, end, index, ..
        })) = rest.first_mut()
        else {
            continue;
        };
        if start == end {
            *start = frontier;
            *end = frontier;
        }
        // Use the same growth in allocation order as a restored heap,
        // even when an earlier view extends beyond this one.
        let growth = offset(end.saturating_sub(frontier))?;
        frontier = frontier.max(*end);
        let text = units
            .get(offset(*start)?..offset(*end)?)
            .ok_or(Fault::Capacity)?;
        let strings = Strings {
            slots: prefix,
            units,
            owner,
            last: cursor.last_string,
            roots: cursor.roots,
        };
        let id = StringId::new(encode(i)?);
        let vacancy = index.relocate(
            text,
            cursor.roots,
            |id| strings.indexed(id),
            growth,
            || gc.check(),
        )?;
        let (rebuilt, root) = cursor
            .roots
            .bind(id, vacancy, growth, text.len())
            .ok_or(Fault::Overflow)?;
        *index = rebuilt;
        HeapSlot::link_string(prefix, index, id)?;
        cursor.last_string = Some(root);
    }
    Ok(())
}

/// Ordinary strings and prefix extensions already follow physical order.
/// For overlapping views, sort by start using only the slots' own links.
fn sorted_spans(slots: &mut [HeapSlot], mut check: impl FnMut() -> GcResult) -> GcResult<u32> {
    let mut head = u32::MAX;
    let mut start_after = u32::MAX;
    let mut ordered = true;
    for (i, row) in slots.iter_mut().enumerate().rev() {
        check()?;
        // Indices are stale after relocation. Use them as sort links until
        // compact_strings rebinds each slot. Syntax proofs stay with the units.
        if let Entry::String { start, slot, .. } = &mut row.0 {
            *slot = head;
            head = encode(i)?;
            ordered &= *start <= start_after;
            start_after = *start;
        }
    }
    if ordered {
        return Ok(head);
    }
    jillclimb_index_sort::linked(
        slots,
        |row| {
            let Entry::String { slot, .. } = &mut row.0 else {
                return None;
            };
            Some(slot)
        },
        |rows, at| {
            let Some(HeapSlot(Entry::String { start, .. })) = rows.get(offset(at)?) else {
                return Err(Fault::InvalidState);
            };
            Ok(*start)
        },
        check,
    )
}

fn parameter<E>(
    slots: &[HeapSlot],
    id: ParameterId,
    arena: Option<HeapIdentity>,
) -> Result<&Parameter, Fault<E>> {
    let Some(HeapSlot(Entry::Parameter(cell))) = slots.get(offset(id.index())?) else {
        return Err(Fault::InvalidState);
    };
    cell.check(id.index(), arena)?;
    Ok(&cell.record)
}

fn length_descriptor(length: u32, writable: bool) -> Descriptor {
    Descriptor {
        configurable: false,
        enumerable: false,
        kind: Kind::Data {
            value: Value::Number(f64::from(length)),
            writable,
        },
    }
}

/// Find where a property operation must run, preserving the receiver
/// separately from any proxy or integer-indexed prototype.
pub fn select<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    key: PropertyKey,
) -> Result<Selection, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let name = Name::known(heap, key).map_err(Fault::widen)?;
    name.select(host, budget, heap, target)
}

/// Resolve a spelling once. A name without a stored key can still
/// reach a virtual property, an integer-indexed object or a proxy.
pub fn select_named<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    target: ObjectId,
    units: &[u16],
) -> Result<Selection, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = heap.find(host, budget, units)?;
    budget.check(host)?;
    let name = Name::String(key, units);
    name.select(host, budget, heap, target)
}

/// Capture `[[OwnPropertyKeys]]` before a guest effect. Exclusions, when
/// present, are already converted property keys. The calling frame releases
/// the list on completion or throw. Terminal faults retire the evaluation.
pub async fn snapshot_keys<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: ObjectId,
    excluded: &[Value],
) -> Result<Keys, Fault<H::Error>>
where
    H: HeapHost,
{
    if heap.floor.is_some() {
        return Err(Fault::InvalidState);
    }
    let pending = heap.key_frame(budget)?;
    let frame = pending.1;
    for &value in excluded {
        budget.charge_fuel(host, 1).await?;
        if !matches!(value, Value::String(_) | Value::Symbol(_)) {
            return Err(Fault::InvalidState);
        }
        heap.check_value(value)?;
    }
    let count = pin!(heap.own_key_count_funded(host, budget, source)).await?;
    let mut cursor = heap.key_order(host, budget, source)?;
    let virtual_keys = offset(cursor.units)?
        .checked_add(usize::from(cursor.virtual_length))
        .ok_or(Fault::Overflow)?;
    let units = virtual_keys.checked_mul(10).ok_or(Fault::Overflow)?;
    let start = heap.work.used;
    let required = start.checked_add(count).ok_or(Fault::Overflow)?;
    let mut guard = budget.reserve(host, live::MemoryBytes, 0)?;
    let mut replacement = pin!(heap.work.grow(host, &mut guard, required)).await?;
    // Until the last host request succeeds, the new scratch is privately
    // owned by the future and the old active frame is untouched.
    pin!(heap.reserve(host, &mut guard, virtual_keys, units)).await?;
    let mut batch = heap.batch();
    let mut used = start;
    let mut ordered_end = start;
    // Virtual indices and namespace exports already form an ordered
    // prefix. Visit every property link once, including tombstones;
    // repeatedly selecting the least remaining rank would be quadratic.
    loop {
        guard.charge_fuel(host, 1).await?;
        let (rank, key) =
            if cursor.exports.is_some() || cursor.unit < cursor.units || cursor.virtual_length {
                let length = cursor.exports.is_none() && cursor.unit == cursor.units;
                let key = cursor
                    .emit(host, &mut guard, &mut batch, None)?
                    .ok_or(Fault::InvalidState)?;
                (length.then_some(Rank::Length), key)
            } else if let Some(index) = cursor.head {
                let mut candidate = None;
                cursor.head = cursor.candidate(&batch, index, None, &mut candidate)?;
                let Some((rank, key)) = candidate else {
                    continue;
                };
                (Some(rank), key)
            } else {
                break;
            };
        let value = key.value();
        let mut skip = false;
        for &other in excluded {
            guard.charge_fuel(host, 1).await?;
            if value.same_value(other) {
                skip = true;
                break;
            }
        }
        if skip {
            continue;
        }
        if used >= required {
            return Err(Fault::InvalidState);
        }
        let dest = replacement.as_mut().unwrap_or(&mut batch.work.slots);
        let slot = dest.write()?.get_mut(used).ok_or(Fault::Capacity)?;
        let index = used;
        used = used.checked_add(1).ok_or(Fault::Overflow)?;
        slot.0 = if let Some(rank) = rank {
            Entry::Ranked(FrameKey::new(frame, index, (rank, key)))
        } else {
            ordered_end = used;
            Entry::Pending(FrameKey::new(frame, index, key), None)
        };
    }
    let dest = replacement.as_mut().unwrap_or(&mut batch.work.slots);
    let rows = dest
        .write()?
        .get_mut(ordered_end..used)
        .ok_or(Fault::Capacity)?;
    pin!(jillclimb_index_sort::sort_funded(
        host,
        &mut guard,
        rows,
        |slot| {
            let Entry::Ranked(row) = &mut slot.0 else {
                return None;
            };
            // Sort only the payload. A duplicate row must not acquire
            // a fresh position in the final ordering.
            (row.frame == frame.serial).then_some(&mut row.key)
        },
        |a, b| a.0.cmp(&b.0)
    ))
    .await?;
    for (index, slot) in (ordered_end..used).zip(rows) {
        guard.charge_fuel(host, 1).await?;
        let Entry::Ranked(row) = slot.0 else {
            return Err(Fault::InvalidState);
        };
        let (_, key) = row.resolve(frame, index)?;
        slot.0 = Entry::Pending(FrameKey::new(frame, index, key), None);
    }
    guard.check(host)?;
    batch.work.replace(guard, replacement, used)?;
    let keys = batch.activate(pending);
    batch.commit();
    Ok(keys)
}

/// Integer handles in serialized values belong to the realm's separate store.
fn check_bigint<E>(value: Value, external: &impl Fn(ObjectKind) -> Result<(), E>) -> Result<(), E> {
    if let Value::BigInt(id) = value {
        external(ObjectKind::BigInt(id))?;
    }
    Ok(())
}

fn trim_target<T>(capacity: usize, live: usize, budget: &Budget) -> Option<usize> {
    if capacity <= live.saturating_mul(TRIM_RATIO) {
        return None;
    }
    let target = live.checked_mul(TRIM_HEADROOM)?;
    if capacity.checked_sub(target)?.checked_mul(size_of::<T>())? < MIN_TRIM_BYTES {
        return None;
    }
    let peak = budget
        .used(Resource::MemoryBytes)
        .checked_add(target.checked_mul(size_of::<T>())?)?;
    if let Limit::Finite(limit) = budget.policy().limit(Resource::MemoryBytes)
        && peak > limit
    {
        return None;
    }
    Some(target)
}

fn byte_size<E>(slots: usize, units: usize) -> Result<usize, Fault<E>> {
    let slots = slots
        .checked_mul(size_of::<HeapSlot>())
        .ok_or(Fault::Overflow)?;
    let units = units.checked_mul(size_of::<u16>()).ok_or(Fault::Overflow)?;
    slots.checked_add(units).ok_or(Fault::Overflow)
}

const fn rank_word(value: u32) -> [u16; 2] {
    let [a, b, c, d] = value.to_le_bytes();
    [u16::from_le_bytes([c, d]), u16::from_le_bytes([a, b])]
}

fn rank_value([high, low]: [u16; 2]) -> u32 {
    (u32::from(high) << 16) | u32::from(low)
}

fn redefine(proposal: Partial, current: Descriptor) -> Option<Descriptor> {
    match proposal.apply::<Infallible>(Some(current), false, |a, b| Ok(a.same_value(b))) {
        Ok(next) => next,
        Err(never) => match never {},
    }
}

fn offset<E>(index: u32) -> Result<usize, Fault<E>> {
    usize::try_from(index).map_err(|_| Fault::Overflow)
}

fn encode<E>(index: usize) -> Result<u32, Fault<E>> {
    u32::try_from(index).map_err(|_| Fault::Overflow)
}

/// Bind both directions in one writable view. The caller checks the rollback
/// floor of the root before staging any new slots on its behalf.
fn publish_original<E>(
    slots: &mut [HeapSlot],
    arena: Option<HeapIdentity>,
    realm: RealmId,
    name: Intrinsic,
    id: ObjectId,
) -> Result<(), Fault<E>> {
    let index = root_index(realm, name)?;
    let target = offset(id.index())?;
    if target == index {
        return Err(Fault::InvalidState);
    }
    let [root, target] = slots
        .get_disjoint_mut([index, target])
        .map_err(|_| Fault::Capacity)?;
    root.vacancy(arena, index)?;
    let original = target
        .object_mut(id)?
        .claim_original(realm, name)
        .ok_or(Fault::InvalidState)?;
    root.0 = Entry::Root(original.id.index());
    Ok(())
}

fn root_index<E>(realm: RealmId, name: Intrinsic) -> Result<usize, Fault<E>> {
    offset(realm.index())?
        .checked_add(name.index())
        .ok_or(Fault::Overflow)
}

/// Tables written before v30 retain their original extent. Read the root
/// and its reverse link through the same host view, including compact tables.
fn intrinsic_id<E>(
    slots: &[HeapSlot],
    realm: RealmId,
    name: Intrinsic,
) -> Result<Option<&u32>, Fault<E>> {
    if let Some(i) = name.index().checked_sub(Intrinsic::LegacyArguments.index())
        && let Some(HeapSlot(Entry::CompactRoots(ids))) =
            slots.get(root_index(realm, Intrinsic::LegacyArguments)?)
    {
        return Ok(ids.get(i).and_then(Option::as_ref));
    }
    Ok(match slots.get(root_index(realm, name)?) {
        Some(HeapSlot(Entry::Root(id))) => Some(id),
        _ => None,
    })
}

fn saved_symbol_index<E>(slots: &[HeapSlot], symbol: WellKnownSymbol) -> Result<usize, Fault<E>> {
    intrinsic_count(slots, RealmId::PRIMARY)?
        .checked_add(symbol.index())
        .ok_or(Fault::Overflow)
}

fn intrinsic_count<E>(slots: &[HeapSlot], realm: RealmId) -> Result<usize, Fault<E>> {
    let tail = root_index(realm, Intrinsic::LegacyArguments)?;
    if matches!(slots.get(tail), Some(HeapSlot(Entry::CompactRoots(_)))) {
        Ok(Intrinsic::ReflectApply.index())
    } else {
        Ok(Intrinsic::ALL.len())
    }
}

fn symbol_index<E>(symbol: WellKnownSymbol) -> Result<usize, Fault<E>> {
    Intrinsic::ALL
        .len()
        .checked_add(symbol.index())
        .ok_or(Fault::Overflow)
}

/// Spell a non-negative integer in decimal for an array-like property key.
/// Twenty digits suffice for all supported 64-bit indices.
pub fn index_units(mut index: usize, units: &mut [u16; 20]) -> Option<&[u16]> {
    let mut start = units.len();
    loop {
        start = start.checked_sub(1)?;
        let digit = u16::try_from(index.checked_rem(10)?).ok()?;
        *units.get_mut(start)? = u16::from(b'0').checked_add(digit)?;
        index = index.checked_div(10)?;
        if index == 0 {
            return units.get(start..);
        }
    }
}

/// Chronology of an already validated guest value in the append-only heap.
/// Immediate string units and references to the separate integer store do
/// not carry a heap allocation index.
pub fn predates(value: Value, owner: ObjectId) -> bool {
    match value {
        Value::Object(id) => id.index() < owner.index(),
        Value::Symbol(id) => id.index() < owner.index(),
        Value::String(id) => id.index() < owner.index() || jillclimb_string_unit::get(id).is_some(),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::BigInt(_) => true,
    }
}

fn point_suffix(text: &[u16], index: usize) -> Option<&[u16]> {
    let (left, right) = text.split_at_checked(index)?;
    if matches!(
        (left.last(), right.first()),
        (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff))
    ) {
        return None;
    }
    Some(right)
}

fn retain_window<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: BufferKind,
    items: &[Value],
) -> Result<BufferKind, Fault<H::Error>>
where
    H: HeapHost,
{
    // Width-one windows never need history and produce the same rows as chunks.
    if items.len() == 1 || matches!(kind, BufferKind::Chunks { .. }) {
        return Ok(BufferKind::Chunks { yielded: true });
    }
    let rest = items.get(1..).ok_or(Fault::InvalidState)?;
    if let BufferKind::Sliding { full, tail } = kind {
        let list = if let Some(tail) = tail {
            heap.list_prefix(tail)?
        } else {
            heap.append_argument(host, budget, None)?
        };
        let last = *rest.last().ok_or(Fault::InvalidState)?;
        let list = heap.append_argument(host, budget, Some((list, last)))?;
        if heap.argument_count(list)? == rest.len() {
            return Ok(BufferKind::Sliding {
                full: list.index(),
                tail: None,
            });
        }
        return Ok(BufferKind::Sliding {
            full,
            tail: Some(list.index()),
        });
    }
    let mut list = heap.append_argument(host, budget, None)?;
    for &value in rest {
        list = heap.append_argument(host, budget, Some((list, value)))?;
    }
    Ok(BufferKind::Sliding {
        full: list.index(),
        tail: None,
    })
}

fn element<E>(
    slots: &mut [HeapSlot],
    id: ObjectId,
) -> Result<&mut jillclimb_promise_elements::Element, Fault<E>> {
    let row = slots.get_mut(offset(id.index())?).ok_or(Fault::Capacity)?;
    let ObjectKind::PromiseFunction(jillclimb_jobs::Function::Element(item)) =
        &mut row.object_mut(id)?.kind
    else {
        return Err(Fault::InvalidState);
    };
    if item.id() != id {
        return Err(Fault::InvalidState);
    }
    Ok(item)
}

fn class_home<E>(view: Strings<'_>, function: ObjectId) -> Result<ObjectId, Fault<E>> {
    let Some(HeapSlot(Entry::Object(owner))) = view.slots.get(offset(function.index())?) else {
        return Err(Fault::InvalidState);
    };
    let index = owner.last().ok_or(Fault::InvalidState)?;
    let Some(HeapSlot(Entry::Property(property))) = view.slots.get(offset(index)?) else {
        return Err(Fault::InvalidState);
    };
    property.previous_for(function, index)?;
    if let PropertyKey::String(key) = property.key
        && view.get(key) == Some(&b"prototype".map(u16::from))
        && let Some(target) = property.fixed_object()
        && target.index() > function.index()
        && target.index() < index
    {
        return Ok(target);
    }
    Err(Fault::InvalidState)
}

/// The receiver caches the first non-bound target. Changing even a single
/// target would stale that cache in every function bound through this one.
/// A joint helper can advance, but its mode and extent stay fixed.
/// Iterator captures must only point to older objects, as required on restore.
const fn has_immutable_capture(kind: &ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::ArrayIterator { .. }
            | ObjectKind::Await { .. }
            | ObjectKind::RawJson
            | ObjectKind::DataView { .. }
            | ObjectKind::TypedArray { .. }
            | ObjectKind::BoundFunction { .. }
            | ObjectKind::PromiseFunction(jillclimb_jobs::Function::Executor { .. })
            | ObjectKind::Symbol(_)
            | ObjectKind::Locale(_)
            | ObjectKind::Duration(_)
            | ObjectKind::Intl { .. }
            | ObjectKind::FormatFunction(_)
            | ObjectKind::DateTimeFormat { bound: Some(_), .. }
            | ObjectKind::NumberFormat { bound: Some(_), .. }
            | ObjectKind::Collator { bound: Some(_), .. }
            | ObjectKind::StringIterator { .. }
            | ObjectKind::CollectionIterator(_)
            | ObjectKind::JointIterator(_)
            | ObjectKind::IteratorHelper(_)
            | ObjectKind::RegExp { .. }
            | ObjectKind::RegExpStringIterator { .. }
            | ObjectKind::WrappedIterator { .. }
            | ObjectKind::AsyncFromSync { .. }
            | ObjectKind::IteratorReject(_)
    )
}

/// Use the same cancellable spelling check on live and restored tags.
fn canonical_locale<E>(
    text: &[u16],
    check: &mut dyn FnMut() -> Result<(), Stop>,
) -> Result<bool, Fault<E>> {
    match jillclimb_canonical_tag::is_canonical(text, check) {
        Ok(valid) => Ok(valid),
        Err(jillclimb_canonical_tag::Error::Step(stop)) => Err(stop.fault()),
        Err(jillclimb_canonical_tag::Error::Overflow) => Err(Fault::Overflow),
        Err(jillclimb_canonical_tag::Error::Capacity) => Err(Fault::Capacity),
    }
}

/// Each new buffer and its unique object are committed together. Both stores
/// are append-only, including after detachment. Checking publication order
/// proves the inverse link for every buffer in one pass without scratch space.
/// Return the number of pending timeout jobs stored in the heap.
pub fn validate_buffer_links<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    buffers: &jillclimb_buffers::Buffers<H>,
) -> Result<usize, SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + jillclimb_buffers::BufferHost,
    R: Reader,
{
    let mut owners = 0usize;
    let mut timers = 0usize;
    for slot in 0..heap.slot_count()? {
        input.check()?;
        let kind = heap.object_at(slot)?;
        if let Some(ObjectKind::ArrayBuffer(id)) = kind {
            if owners >= buffers.count() || usize::try_from(id.index()).ok() != Some(owners) {
                return Err(SnapshotError::Invalid);
            }
            owners = owners.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if let Some(ObjectKind::Promise(promise)) = kind
            && let Some(waiter) = promise.waiter()
        {
            // Promise decoding checks alignment and publication order.
            // A wait must link to a live shared word and its own first
            // resolving function, never to an arbitrary callable.
            input.check()?;
            if waiter.buffer.index() >= slot
                || waiter.resolve.index() <= slot
                || waiter.resolve.index() >= heap.slot_count()?
            {
                return Err(SnapshotError::Invalid);
            }
            let Some(ObjectKind::ArrayBuffer(id)) = heap.object_at(waiter.buffer.index())? else {
                return Err(SnapshotError::Invalid);
            };
            let (shape, external) = buffers.snapshot_shape(id)?;
            if external
                || !shape.is_shared()
                || shape.byte_length().saturating_sub(waiter.byte_offset) < 4
            {
                return Err(SnapshotError::Invalid);
            }
            let Some(ObjectKind::PromiseFunction(jillclimb_jobs::Function::Resolve(pair))) =
                heap.object_at(waiter.resolve.index())?
            else {
                return Err(SnapshotError::Invalid);
            };
            let promise = ObjectId::new(slot);
            if pair != jillclimb_jobs::Promise::new(promise).1 {
                return Err(SnapshotError::Invalid);
            }
            // The shared buffer may come from any realm. The intrinsic
            // resolver is created alongside the promise and enters its realm.
            if heap.has_secondary() {
                input.check()?;
                if heap.realm_of(promise)? != heap.realm_of(waiter.resolve)? {
                    return Err(SnapshotError::Invalid);
                }
            }
            if waiter.deadline.is_some() {
                timers = timers.checked_add(1).ok_or(SnapshotError::Invalid)?;
            }
        }
        let Some(ObjectKind::TypedArray { buffer, .. } | ObjectKind::DataView { buffer, .. }) =
            kind
        else {
            continue;
        };
        if buffer.index() >= slot {
            return Err(SnapshotError::Invalid);
        }
        let Some(ObjectKind::ArrayBuffer(id)) = heap.object_at(buffer.index())? else {
            return Err(SnapshotError::Invalid);
        };
        let (shape, _) = buffers.snapshot_shape(id)?;
        if let Some(ObjectKind::TypedArray { view, .. }) = kind
            && (!view.valid_for(shape)
                || (!view.is_fixed_length(shape) && !heap.extensible(ObjectId::new(slot))?))
        {
            return Err(SnapshotError::Invalid);
        }
        if let Some(ObjectKind::DataView { view, .. }) = kind
            && !view.valid_for(shape)
        {
            return Err(SnapshotError::Invalid);
        }
    }
    if owners != buffers.count() {
        return Err(SnapshotError::Invalid);
    }
    Ok(timers)
}
