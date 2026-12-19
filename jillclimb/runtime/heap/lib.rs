//! Instance-local storage. Handles address flat slots, so cycles never
//! require native recursion, even during destruction.
#![no_std]

use core::convert::Infallible;
use core::num::{NonZeroU32, NonZeroUsize};
use core::ops::{ControlFlow, Deref, DerefMut, Range};
use core::pin::pin;

use jillclimb_disposal::{Action, List, Mode, ResourceId, Stack};
use jillclimb_duration::Duration;
use jillclimb_for_in::Replay;
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_record::{KeyRole, Parameter, Record};
use jillclimb_heap_storage::Storage;
use jillclimb_intrinsic::{Builtin, Intrinsic, IteratorField, WellKnownSymbol};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Reservation, Resource, Stop};
use jillclimb_private_element::{Link, Member};
use jillclimb_property::{Change, Descriptor, Kind, Partial, array_index};
use jillclimb_property_index::{InvalidLink, Links};
use jillclimb_segment::Segments;
use jillclimb_snapshot::{
    Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Traversal, Writer,
};
use jillclimb_string_index::{Digest, Index, Placement, Probe, Roots as StringRoots};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::{
    ExportId, ObjectId, ParameterId, PrivateId, PropertyKey, RealmId, StringId, SymbolId, Value,
};
use jillclimb_weak_cell::{Cell, Target};

pub use jillclimb_for_in::{ForIn, ForInId, ForInKey, ForInKeyId, ForInList};
pub use jillclimb_heap_record::{ClassField, JointItem};
pub use jillclimb_heap_storage::{copy, copy_funded};
pub use jillclimb_namespace::{PropertyRead, Target as NamespaceTarget};
pub use jillclimb_object_kind::{
    ActiveIterator, ArrayIteration, AsyncGenerator, GeneratorState, JointIterator, JointKind,
    ObjectKind, ProxyKind, ProxySlots, ZipMode,
};
pub use jillclimb_private_element::{PrivateBinding, PrivateElement, PrivateSet};

pub const INTL_FALLBACK: &str = "IntlLegacyConstructedSymbol";

const LENGTH: &[u16] = &[108, 101, 110, 103, 116, 104];

/// Both views must expose the same stable, initialized storage. Only the
/// caller's requested number of slots may be exposed.
pub trait HeapHost: Host {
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

pub struct Heap<H: HeapHost> {
    slots: Storage<H::HeapSlots>,
    units: Storage<H::StringUnits>,
    work: Work<H::HeapSlots>,
    cursor: Cursor,
    floor: Option<Floor>,
}

impl<H: HeapHost> Heap<H> {
    /// A traversal borrows this heap only until the next observable call.
    pub const fn instance_path(&self) -> InstancePath<'_, H> {
        InstancePath {
            heap: self,
            pages: Storage::empty(),
            count: 0,
        }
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
        if let Entry::Export { owner, .. } = self.slot(index)? {
            let id = ExportId::new(index).ok_or(Fault::InvalidState)?;
            Ok(Some((owner, id)))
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
            Ok(Some(object.kind))
        } else {
            Ok(None)
        }
    }
}

impl<H: HeapHost> Heap<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            units: Storage::empty(),
            work: Work::new(),
            cursor: Cursor {
                realm: RealmId::PRIMARY,
                last_global: None,
                primary_shadow: None,
                slots: 0,
                replacements: 0,
                parameters: 0,
                units: 0,
                last_string: None,
                roots: StringRoots::EMPTY,
                last_template: None,
                last_field: None,
            },
            floor: None,
        }
    }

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
        let mut guard = match budget.reserve_live(host, Resource::MemoryBytes, 0) {
            Ok(guard) => guard,
            Err(stop) => return Err(stop.fault()),
        };
        let replacement = pin!(self.replacement(host, &mut guard, slots, units)).await?;
        if let Err(error) = guard.release::<Infallible>(Resource::MemoryBytes, old_bytes) {
            return Err(error.widen());
        }
        if replacement.slots.capacity() != 0 {
            self.slots = replacement.slots;
        }
        if replacement.units.capacity() != 0 {
            self.units = replacement.units;
        }
        guard.keep();
        Ok(())
    }

    /// Move published objects and strings, dropping unpublished cells and
    /// slack. An embedder can hold any public handle across a host call.
    /// Those handles are conservative roots and keep their slot numbers.
    pub async fn collect(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        if self.floor.is_some() || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
        let old = byte_size(self.slots.capacity(), self.units.capacity())?;
        let mut guard = budget
            .reserve_live(host, Resource::MemoryBytes, 0)
            .map_err(Stop::fault)?;
        let fresh =
            pin!(self.replacement(host, &mut guard, self.cursor.slots, self.cursor.units)).await?;
        self.slots = fresh.slots;
        self.units = fresh.units;
        let retired = guard.release(Resource::MemoryBytes, old);
        guard.keep();
        retired?;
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
        self.work.active != 0
    }

    /// Copy a trusted, pristine intrinsic graph into fresh host storage.
    /// Expose this only on a sealed template. The template owner must also
    /// account for the original bootstrap work using the receiving policy.
    pub async fn duplicate(&self, host: &H, budget: &mut Budget) -> Result<Self, Fault<H::Error>> {
        if self.floor.is_some() || self.has_work() {
            return Err(Fault::InvalidState);
        }
        let slots = self.slots.capacity();
        let units = self.units.capacity();
        if self.cursor.slots > slots || self.cursor.units > units {
            return Err(Fault::Capacity);
        }
        let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let fresh = pin!(self.replacement(host, &mut guard, slots, units)).await?;
        guard.keep();
        Ok(Self {
            slots: fresh.slots,
            units: fresh.units,
            work: Work::new(),
            cursor: self.cursor,
            floor: None,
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
            let mut fresh = Storage::accepted(buffer, slots);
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
            let mut fresh = Storage::accepted(buffer, units);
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
        Ok(slot.0)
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
        Ok(&mut all.get_mut(index).ok_or(Fault::Capacity)?.0)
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
        entry: Entry,
    ) -> Result<u32, Fault<Infallible>> {
        let index = self.cursor.slots;
        let id = encode(index)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let watermark = self.cursor.units;
        let mut roots = self.cursor.roots;
        let slots = self.available_slots()?;
        let (old, tail) = slots.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
        let slot = tail.first_mut().ok_or(Fault::Capacity)?;
        let mut entry = entry;
        budget.poll(host).map_err(Stop::fault)?;
        if let Entry::String {
            start, end, index, ..
        } = &mut entry
        {
            let growth = offset(*end)?.saturating_sub(watermark);
            roots.insert(
                StringId::new(id),
                index,
                growth,
                offset(end.checked_sub(*start).ok_or(Fault::InvalidState)?)?,
            );
            HeapSlot::link_string(old, index, StringId::new(id))?;
        }
        slot.0 = entry;
        self.cursor.roots = roots;
        self.cursor.slots = next;
        Ok(id)
    }

    pub fn initialize_roots(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::Error>> {
        if self.cursor.slots != 0 {
            return Err(Fault::InvalidState);
        }
        let n = Intrinsic::ALL
            .len()
            .checked_add(WellKnownSymbol::ALL.len())
            .ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::Fuel, n)?;
        let roots = self.slots.write()?.get_mut(..n).ok_or(Fault::Capacity)?;
        budget.check(host)?;
        roots.fill(HeapSlot(Entry::Root(None)));
        self.cursor.slots = n;
        Ok(())
    }

    fn install(&mut self, index: usize, id: u32) -> Result<(), Fault<H::Error>> {
        let slot = self.slot_mut(index)?;
        if !matches!(slot, Entry::Root(None)) {
            return Err(Fault::InvalidState);
        }
        *slot = Entry::Root(Some(id));
        Ok(())
    }

    pub fn install_intrinsic(
        &mut self,
        name: Intrinsic,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let object = self.object(id)?;
        if object.realm != self.realm()
            || (name == Intrinsic::ObjectPrototype && object.prototype.is_some())
        {
            return Err(Fault::InvalidState);
        }
        self.install(root_index(self.realm(), name)?, id.index())
    }

    pub fn install_symbol(
        &mut self,
        name: WellKnownSymbol,
        id: SymbolId,
    ) -> Result<(), Fault<H::Error>> {
        self.symbol(id)?;
        self.install(symbol_index(name)?, id.index())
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
        if let Some(offset) = name.index().checked_sub(Intrinsic::LegacyArguments.index())
            && let Entry::CompactRoots(ids) =
                self.slot(encode(root_index(realm, Intrinsic::LegacyArguments)?)?)?
        {
            let id = ids
                .get(offset)
                .copied()
                .flatten()
                .ok_or(Fault::InvalidState)?;
            return Ok(ObjectId::new(id));
        }
        let Entry::Root(Some(id)) = self.slot(encode(root_index(realm, name)?)?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(ObjectId::new(id))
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
        let Entry::Realm(scope) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        Ok(scope.get())
    }

    pub const fn has_secondary(&self) -> bool {
        self.cursor.last_global.is_some()
    }

    /// Link every restored intrinsic table back to its global scope.
    pub fn global_at(&self, index: u32) -> Result<Option<(RealmId, u32)>, Fault<H::Error>> {
        if let Entry::Realm(scope) = self.slot(index)? {
            let realm = RealmId::new(index.checked_add(1).ok_or(Fault::Overflow)?);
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
        let index = self
            .intrinsic_count(RealmId::PRIMARY)?
            .checked_add(name.index())
            .ok_or(Fault::Overflow)?;
        let Entry::Root(Some(id)) = self.slot(encode(index)?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(SymbolId::new(id))
    }

    fn intrinsic_count(&self, realm: RealmId) -> Result<usize, Fault<H::Error>> {
        let tail = root_index(realm, Intrinsic::LegacyArguments)?;
        if matches!(
            self.slots()?.get(tail),
            Some(HeapSlot(Entry::CompactRoots(_)))
        ) {
            Ok(Intrinsic::ReflectApply.index())
        } else {
            Ok(Intrinsic::ALL.len())
        }
    }

    pub fn create_symbol(
        &mut self,
        host: &H,
        budget: &mut Budget,
        description: Option<StringId>,
    ) -> Result<SymbolId, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(id) = description {
            self.string(id)?;
        }
        Ok(SymbolId::new(self.push(
            host,
            budget,
            Entry::Symbol(description),
        )?))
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

    fn read_symbol(&self, id: SymbolId) -> Result<Symbol, Fault<H::Error>> {
        let slot = self.slot(id.index())?;
        if let Entry::Symbol(description) = slot {
            return Ok(Symbol::Unique(description));
        }
        if let Entry::RegisteredSymbol(key, _) = slot {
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
        if let Some(symbol) = self.find_registered_symbol(host, budget, key)? {
            return Ok(symbol);
        }
        Ok(SymbolId::new(self.push(
            host,
            budget,
            Entry::RegisteredSymbol(key, Proof::default()),
        )?))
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
        for (index, slot) in (start..slots.len()).zip(candidates) {
            budget.charge(host, Resource::Fuel, 1)?;
            if matches!(slot.0, Entry::RegisteredSymbol(name, _) if name == key) {
                return Ok(Some(SymbolId::new(encode::<H::Error>(index)?)));
            }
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

    /// Publish a reserved registration and its owner link together.
    pub fn register_cell(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        target: Target,
        held: Value,
        token: Option<Target>,
    ) -> Result<(), Fault<H::Error>> {
        let ObjectKind::FinalizationRegistry { cleanup, last } = self.kind(owner)? else {
            return Err(Fault::InvalidState);
        };
        let mut batch = self.batch();
        let index = batch.push(
            host,
            budget,
            Entry::FinalizationCell {
                owner,
                previous: last,
                cell: Cell::Registered {
                    target,
                    held,
                    token,
                },
            },
        )?;
        batch.commit_kind(
            host,
            budget,
            owner,
            ObjectKind::FinalizationRegistry {
                cleanup,
                last: Some(index),
            },
        )
    }

    /// The latest entry for a token determines membership. A cutoff
    /// removes all earlier registrations with one cancellable update.
    pub fn unregister_cells(
        &mut self,
        host: &H,
        budget: &mut Budget,
        registry: ObjectId,
        token: Target,
    ) -> Result<bool, Fault<H::Error>> {
        let ObjectKind::FinalizationRegistry { last, .. } = self.kind(registry)? else {
            return Err(Fault::InvalidState);
        };
        let mut next = last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::FinalizationCell {
                owner,
                previous,
                cell,
            } = self.slot(index)?
            else {
                return Err(Fault::InvalidState);
            };
            if owner != registry || previous.is_some_and(|id| id >= index) {
                return Err(Fault::InvalidState);
            }
            if cell.token() == Some(token) {
                if matches!(cell, Cell::Removed(_)) {
                    return Ok(false);
                }
                let entry = self.slot_mut(offset(index)?)?;
                budget.check(host)?;
                *entry = Entry::FinalizationCell {
                    owner,
                    previous,
                    cell: Cell::Removed(token),
                };
                return Ok(true);
            }
            next = previous;
        }
        Ok(false)
    }

    pub fn strings(&self) -> Result<Strings<'_>, Fault<H::Error>> {
        self.string_view()
    }

    fn string_view<E>(&self) -> Result<Strings<'_>, Fault<E>> {
        Ok(Strings {
            slots: self.slots()?,
            units: self.units()?,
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
        for chunk in dest.chunks_mut(256) {
            budget.charge_fuel(host, chunk.len()).await?;
            chunk.fill(0);
        }
        if pin!(source.render(host, budget, strings, Some(dest))).await? != len {
            return Err(Fault::InvalidState);
        }
        let placement = pin!(strings.placement_funded(host, budget, dest)).await?;
        self.finish_funded(host, budget, len, &placement)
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
        let mut output = UnitWriter(dest.iter_mut());
        pin!(source.generate(host, budget, strings, &mut output)).await?;
        if output.remaining() != 0 {
            return Err(Fault::InvalidState);
        }
        let placement = pin!(strings.placement_funded(host, budget, dest)).await?;
        self.finish_funded(host, budget, len, &placement)
    }

    fn finish_funded(
        &mut self,
        host: &H,
        budget: &mut Budget,
        len: usize,
        placement: &Placement,
    ) -> Result<StringId, Fault<H::Error>> {
        budget.check(host)?;
        match *placement {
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
                let mut output = UnitWriter(dest.iter_mut());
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
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let slots: &[HeapSlot] = self.slots.read()?;
        let slots = slots.get(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let units: &mut [u16] = self.units.write()?;
        let (units, tail) = units
            .split_at_mut_checked(self.cursor.units)
            .ok_or(Fault::Capacity)?;
        let tail = tail.get_mut(..capacity).ok_or(Fault::Capacity)?;
        if matches!(suffix, Suffix::Scratch(_)) {
            for part in tail.chunks_mut(256) {
                budget
                    .spend(host, Resource::Fuel, part.len())
                    .map_err(Stop::fault)?;
                part.fill(0);
            }
        }
        let strings = Strings {
            slots,
            units,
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
        index: Index,
    ) -> Result<StringId, Fault<Infallible>> {
        let end = self.cursor.units.checked_add(len).ok_or(Fault::Overflow)?;
        let entry = Entry::String {
            validated: Validation::default(),
            start: encode(start)?,
            end: encode(end)?,
            index,
        };
        let id = StringId::new(self.append_slot(host, budget, entry)?);
        self.cursor.last_string = Some(id);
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
            return self.finish_funded(host, budget, 0, &placement);
        }
        let index = match placement {
            Placement::Existing(id) => return Ok(id),
            Placement::Vacant(index) => index,
        };
        let Entry::String { start, .. } = self.slot(source.index())? else {
            return Err(Fault::InvalidState);
        };
        let entry = Entry::String {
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
        self.cursor.last_string = Some(id);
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
        let size = units.len();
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

    /// A template site is private to this realm and its retained code.
    pub async fn template(
        &self,
        host: &H,
        budget: &mut Budget,
        site: TemplateSite,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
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

    pub fn create_object(
        &mut self,
        host: &H,
        budget: &mut Budget,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(id) = prototype {
            self.object(id)?;
        }
        let object = Object {
            realm: self.realm(),
            kind,
            prototype,
            state: ObjectState::Checked,
            restore_link: self.realm().index(),
            extensible: true,
            last: None,
            private: None,
        };
        Ok(ObjectId::new(self.push(
            host,
            budget,
            Entry::Object(object),
        )?))
    }

    /// Called immediately after creating the current realm's original
    /// constructor. Neither history slot can be named by guest code.
    pub fn initialize_regexp(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::Error>> {
        let ctor = self.intrinsic(Intrinsic::RegExp)?;
        let next = ctor.index().checked_add(1).ok_or(Fault::Overflow)?;
        if self.slot_count()? != next {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 2)?;
        let mut batch = self.batch();
        let (head, tail) = jillclimb_regexp_record::History::empty().split();
        batch.push(host, budget, Entry::RegExpHead(head))?;
        batch.push(host, budget, Entry::RegExpTail(tail))?;
        batch.commit();
        Ok(())
    }

    pub fn regexp_history(&self) -> Result<jillclimb_regexp_record::History, Fault<H::Error>> {
        self.history_of(self.intrinsic(Intrinsic::RegExp)?)
    }

    fn history_of(
        &self,
        ctor: ObjectId,
    ) -> Result<jillclimb_regexp_record::History, Fault<H::Error>> {
        let start = offset(ctor.index())?;
        let Some(
            [
                HeapSlot(Entry::Object(_)),
                HeapSlot(Entry::RegExpHead(head)),
                HeapSlot(Entry::RegExpTail(tail)),
                ..,
            ],
        ) = self.slots()?.get(start..)
        else {
            return Err(Fault::InvalidState);
        };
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
        let id = batch.create_object(host, budget, ObjectKind::Duration(head), prototype)?;
        batch.push(host, budget, Entry::DurationTail(tail))?;
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }

    pub fn duration(&self, id: ObjectId) -> Result<Duration, Fault<H::Error>> {
        let ObjectKind::Duration(head) = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        let next = id.index().checked_add(1).ok_or(Fault::InvalidState)?;
        let Entry::DurationTail(tail) = self.slot(next)? else {
            return Err(Fault::InvalidState);
        };
        Duration::join(head, tail).ok_or(Fault::InvalidState)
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
        let id = batch.create_object(
            host,
            budget,
            ObjectKind::BoundFunction { target, count },
            prototype,
        )?;
        batch.push(host, budget, Entry::BoundReceiver { receiver, base })?;
        for &value in args {
            batch.push(host, budget, Entry::BoundArgument(value))?;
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
        let (Entry::BoundReceiver {
            receiver: value, ..
        }
        | Entry::BoundArgument(value)) = self.slot(slot)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(value)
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
        budget.charge(host, Resource::Fuel, 1)?;
        let entry = self.argument_entry(item)?;
        Ok(ArgumentList(self.push(host, budget, entry)?))
    }

    fn argument_entry(
        &self,
        item: Option<(ArgumentList, Value)>,
    ) -> Result<Entry, Fault<H::Error>> {
        let count = if let Some((previous, value)) = item {
            self.check_value(value)?;
            let Entry::Argument { count, .. } = self.slot(previous.0)? else {
                return Err(Fault::InvalidState);
            };
            count.checked_add(1).ok_or(Fault::Overflow)?
        } else {
            0
        };
        Ok(Entry::Argument {
            count,
            item,
            claimed: false,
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
        let list = ArgumentList(index);
        self.argument_count(list)?;
        Ok(list)
    }

    pub fn argument_count(&self, list: ArgumentList) -> Result<usize, Fault<H::Error>> {
        let Entry::Argument { count, .. } = self.slot(list.0)? else {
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
        self.walk_arguments(host, budget, list, None)
    }

    fn walk_arguments(
        &self,
        host: &H,
        budget: &mut Budget,
        mut list: ArgumentList,
        mut dst: Option<&mut [Value]>,
    ) -> Result<Value, Fault<H::Error>> {
        let mut remaining = self.argument_count(list)?;
        let mut first = Value::Undefined;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::Argument { count, item, .. } = self.slot(list.0)? else {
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
            list = previous;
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
        let id = batch.create_object(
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
        let Entry::JointItem(item, _) = self.slot(slot)? else {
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
        if !matches!(
            self.kind(id)?,
            ObjectKind::JointIterator(JointIterator {
                state: GeneratorState::Executing,
                kind: JointKind::Zip(_) | JointKind::Keyed(_),
                ..
            })
        ) {
            return Err(Fault::InvalidState);
        }
        let slot = self.joint_slot(id, index)?;
        let Entry::JointItem(item, _) = self.slot_mut(offset(slot)?)? else {
            return Err(Fault::InvalidState);
        };
        if item.done {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 1)?;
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
            if let Some(at) = NonZeroUsize::new(prior.len())
                && Keys::index_key(prior, key, Some(at))?
            {
                return Err(Fault::InvalidState);
            }
        }
        Ok(Entry::JointItem(item, [None; 2]))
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
        let Entry::Object(object) = self.slot_mut(offset(id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(object)
    }

    /// Only the receiver participates in a private name lookup.
    pub fn private(
        &self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
        name: PrivateId,
    ) -> Result<Option<PrivateElement>, Fault<H::Error>> {
        let result = self.private_link(object, name, || budget.charge(host, Resource::Fuel, 1))?;
        budget.check(host)?;
        Ok(result.map(|(_, element)| element))
    }

    fn private_link<F>(
        &self,
        object: ObjectId,
        name: PrivateId,
        mut charge: impl FnMut() -> Result<(), F>,
    ) -> Result<Option<(u32, PrivateElement)>, F>
    where
        F: From<Fault<H::Error>>,
    {
        charge()?;
        Link::find(object, name, self.object(object)?.private, |index| {
            charge()?;
            Ok(self.private_entry(index)?)
        })
    }

    fn private_entry(&self, index: u32) -> Result<Link, Fault<H::Error>> {
        let Entry::Private(link, _) = self.slot(index)? else {
            return Err(Fault::InvalidState);
        };
        Ok(link)
    }

    fn check_private_functions(&self, element: PrivateElement) -> Result<(), Fault<H::Error>> {
        element.check_functions(|id| {
            if !matches!(self.kind(id)?, ObjectKind::Function { .. }) {
                return Err(Fault::InvalidState);
            }
            Ok(())
        })
    }

    /// Reserve one slot first. A duplicate brand returns false. Ordinary
    /// property extensibility and integrity have no effect on private names.
    pub fn add_private(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        name: PrivateId,
        element: PrivateElement,
    ) -> Result<bool, Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        if self.private(host, budget, owner, name)?.is_some() {
            return Ok(false);
        }
        self.check_private_functions(element)?;
        if let PrivateElement::Field(value) = element {
            self.check_value(value)?;
        }
        self.link_private(host, budget, owner, name, Member::Own(element))?;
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
        let mut object = self.object(owner)?;
        let index = NonZeroU32::new(encode(self.cursor.slots)?).ok_or(Fault::InvalidState)?;
        let previous = object.private.replace(index);
        let link = Link {
            owner,
            name,
            member,
            previous,
        };
        self.link_entry(
            host,
            budget,
            owner,
            object,
            Entry::Private(link, PrivateProof::default()),
        )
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
                if old.is_some() && self.private(host, budget, receiver, link.name)?.is_some() {
                    return Ok(false);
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
                let id = batch.push(
                    host,
                    budget,
                    Entry::Private(installed, PrivateProof::default()),
                )?;
                previous = Some(NonZeroU32::new(id).ok_or(Fault::InvalidState)?);
            }
        }
        batch.heap.floor = batch.floor;
        let object = batch.heap.object_mut(receiver)?;
        budget.check(host)?;
        object.private = previous;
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
        let found = self.private_link(owner, name, || budget.charge(host, Resource::Fuel, 1))?;
        self.check_value(value)?;
        budget.check(host)?;
        match found {
            None
            | Some((_, PrivateElement::Method(_) | PrivateElement::Accessor { set: None, .. })) => {
                Ok(PrivateSet::Reject)
            }
            Some((_, PrivateElement::Accessor { set: Some(id), .. })) => Ok(PrivateSet::Setter(id)),
            Some((index, PrivateElement::Field(_))) => {
                let Entry::Private(link, _) = self.slot_mut(offset(index)?)? else {
                    return Err(Fault::InvalidState);
                };
                budget.check(host)?;
                link.member = Member::Own(PrivateElement::Field(value));
                Ok(PrivateSet::Written)
            }
        }
    }

    pub fn kind(&self, id: ObjectId) -> Result<ObjectKind, Fault<H::Error>> {
        self.kind_compact(id).map_err(Fault::widen)
    }

    /// Resolve a guest object without space for a host-service payload.
    pub fn kind_compact(&self, id: ObjectId) -> Result<ObjectKind, Fault<Infallible>> {
        Ok(self.object(id)?.kind)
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

    /// Identify an original intrinsic capability issued in heap order.
    /// Later thenable adoption pairs cannot own a suspended operation.
    pub fn original_pair(
        &self,
        callbacks: jillclimb_jobs::Callbacks,
    ) -> Result<jillclimb_jobs::Resolver, Fault<H::Error>> {
        let resolve = self.object(callbacks.resolve)?;
        let ObjectKind::PromiseFunction(jillclimb_jobs::Function::Resolve(pair)) = resolve.kind
        else {
            return Err(Fault::InvalidState);
        };
        if pair.promise().index() >= callbacks.resolve.index()
            || callbacks.resolve.index() >= callbacks.reject.index()
            || jillclimb_jobs::Promise::new(pair.promise()).1 != pair
            || self.kind(callbacks.reject)?
                != ObjectKind::PromiseFunction(jillclimb_jobs::Function::Reject(pair))
            || self.realm_of(callbacks.reject)? != resolve.realm
            || self.realm_of(pair.promise())? != resolve.realm
        {
            return Err(Fault::InvalidState);
        }
        Ok(pair)
    }

    /// Use the result itself to reject duplicate owners during restore.
    /// Distinct callback identities alone do not guarantee exclusivity.
    pub fn reserve_result(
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

    /// All transfers refer directly to the original list, including a
    /// transfer of a stack that was itself created by `move`.
    pub fn disposable_stack(
        &self,
        id: ObjectId,
    ) -> Result<Option<(ObjectId, List)>, Fault<H::Error>> {
        let ObjectKind::DisposableStack(stack) = self.kind(id)? else {
            return Ok(None);
        };
        match stack {
            Stack::Original(list) => Ok(Some((id, list))),
            Stack::Moved(root) => Ok(Some((root, self.disposable_list(root)?))),
        }
    }

    fn disposable_list(&self, root: ObjectId) -> Result<List, Fault<H::Error>> {
        let ObjectKind::DisposableStack(Stack::Original(list)) = self.kind(root)? else {
            return Err(Fault::InvalidState);
        };
        Ok(list)
    }

    /// Every captured identity exists before insertion. Restore calls
    /// this same operation while only the preceding slots are visible.
    fn resource_entry(
        &self,
        root: ObjectId,
        action: Action,
    ) -> Result<(Entry, List), Fault<H::Error>> {
        let list = self.disposable_list(root)?;
        let method = match action {
            Action::Use {
                method,
                receiver,
                fallback,
            } => {
                if fallback && list.mode() != Mode::Async {
                    return Err(Fault::InvalidState);
                }
                self.object(receiver)?;
                Some(method)
            }
            Action::Adopt {
                realm,
                method,
                value,
            } => {
                self.global_scope(realm)?;
                self.check_value(value)?;
                Some(method)
            }
            Action::Defer(method) => Some(method),
            Action::Empty if list.mode() == Mode::Async => None,
            Action::Empty => return Err(Fault::InvalidState),
        };
        if let Some(method) = method
            && !self.kind(method)?.is_callable()
        {
            return Err(Fault::InvalidState);
        }
        let entry = Entry::Resource {
            root,
            previous: list.head(),
            action,
        };
        Ok((entry, list.pushed(self.slot_count()?)))
    }

    /// A getter can move or dispose the list before registration resumes.
    /// Reload its owner and head, then publish the new link atomically.
    pub async fn add_resource(
        &mut self,
        host: &H,
        budget: &mut Budget,
        root: ObjectId,
        action: Action,
    ) -> Result<(), Fault<H::Error>> {
        let (entry, list) = self.resource_entry(root, action)?;
        if list.owner(root).is_none() {
            return budget.check(host);
        }
        pin!(self.reserve(host, budget, 1, 0)).await?;
        let mut batch = self.batch();
        batch.push(host, budget, entry)?;
        batch.commit_kind(
            host,
            budget,
            root,
            ObjectKind::DisposableStack(Stack::Original(list)),
        )
    }

    pub fn resource(
        &self,
        owner: ObjectId,
        id: ResourceId,
    ) -> Result<(Action, Option<ResourceId>), Fault<H::Error>> {
        let Entry::Resource {
            root,
            previous,
            action,
        } = self.slot(id.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if root != owner
            || root.index() >= id.index()
            || previous.is_some_and(|p| p.index() >= id.index())
        {
            return Err(Fault::InvalidState);
        }
        Ok((action, previous))
    }

    /// Revocable proxies and their revokers occupy adjacent slots. Borrow
    /// both from the same storage view before clearing either reference.
    pub fn revoke_proxy(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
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
        let (Entry::Object(target), Entry::Object(revoker)) = (&mut target.0, &mut revoker.0)
        else {
            return Err(Fault::InvalidState);
        };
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

    /// Only ECMAScript functions can carry a home object.
    pub fn home(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let ObjectKind::Function { home, .. } = self.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        Ok(home)
    }

    /// Initialize unpublished internal slots. The enclosing transaction
    /// must check cancellation before making the object visible.
    pub fn set_kind(&mut self, id: ObjectId, kind: ObjectKind) -> Result<(), Fault<H::Error>> {
        self.object_mut(id)?.kind = kind;
        Ok(())
    }

    /// Obtain the destination and check cancellation before a synchronous
    /// transition commits related state, such as a queue of promise reactions.
    /// The callback must meter its work and publish nothing on error.
    pub fn transition(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        update: impl FnOnce(&mut Budget) -> Result<ObjectKind, Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        let object = self.object_mut(id)?;
        budget.check(host)?;
        object.kind = update(budget)?;
        Ok(())
    }

    /// Publish both sides of a promise reaction with its queue entry.
    /// Check both destinations before the queue can change.
    pub fn transition_promises(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: ObjectId,
        output: ObjectId,
        update: impl FnOnce(
            &mut Budget,
            &mut jillclimb_jobs::Promise,
            &mut jillclimb_jobs::Promise,
        ) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        let from = offset(source.index())?;
        let to = offset(output.index())?;
        self.writable(from)?;
        self.writable(to)?;
        let slots = self.slots.write()?;
        let [source, output] = slots
            .get_disjoint_mut([from, to])
            .map_err(|_| Fault::InvalidState)?;
        let (Entry::Object(from), Entry::Object(to)) = (&mut source.0, &mut output.0) else {
            return Err(Fault::InvalidState);
        };
        let (ObjectKind::Promise(mut source), ObjectKind::Promise(mut output)) =
            (from.kind, to.kind)
        else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        update(budget, &mut source, &mut output)?;
        from.kind = ObjectKind::Promise(source);
        to.kind = ObjectKind::Promise(output);
        Ok(())
    }

    pub fn prototype(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        Ok(object.prototype)
    }

    /// An empty ordinary object cannot intercept an assignment to any
    /// key. Stop at exotic objects, including those with virtual keys.
    pub fn empty_parent(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let object = self.object(id)?;
        if matches!(object.kind, ObjectKind::Ordinary) && object.last.is_none() {
            Ok(object.prototype)
        } else {
            Ok(None)
        }
    }

    pub fn extensible(&self, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        Ok(object.extensible)
    }

    pub fn prevent_extensions(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object_mut(id)?;
        budget.check(host)?;
        object.check_ordinary_elements()?;
        object.extensible = false;
        Ok(())
    }

    /// The caller supplies the shape of this view's backing buffer
    /// immediately before the transition, without an intervening suspension.
    pub fn prevent_typed_extensions(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        shape: jillclimb_typed_array::Buffer,
    ) -> Result<bool, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object_mut(id)?;
        budget.check(host)?;
        let ObjectKind::TypedArray { view, .. } = object.kind else {
            return Err(Fault::InvalidState);
        };
        if !view.is_fixed_length(shape) {
            return Ok(false);
        }
        object.extensible = false;
        Ok(true)
    }

    pub fn set_prototype(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<bool, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let object = self.object(id)?;
        object.require_ordinary_methods()?;
        if object.prototype == prototype {
            return Ok(true);
        }
        let root = self
            .slots()?
            .get(root_index(object.realm, Intrinsic::ObjectPrototype)?);
        if !object.extensible
            || matches!(root,Some(HeapSlot(Entry::Root(Some(i)))) if *i==id.index())
        {
            return Ok(false);
        }
        let mut next = prototype;
        while let Some(parent) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            if parent == id {
                return Ok(false);
            }
            let obj = self.object(parent)?;
            // OrdinarySetPrototypeOf stops at an exotic [[GetPrototypeOf]].
            if matches!(obj.kind, ObjectKind::Proxy { .. }) {
                break;
            }
            next = obj.prototype;
        }
        let object = self.object_mut(id)?;
        budget.check(host)?;
        object.prototype = prototype;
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
        let found = if let Some(key) = self.find(host, budget, units)? {
            self.own(host, budget, id, PropertyKey::String(key))?
        } else {
            budget.charge(host, Resource::Fuel, 1)?;
            self.virtual_property(self.kind(id)?, units)?
        };
        budget.check(host)?;
        Ok(found)
    }

    fn virtual_property(
        &self,
        kind: ObjectKind,
        units: &[u16],
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        if matches!(kind, ObjectKind::Proxy { .. }) {
            return Err(Fault::Unsupported);
        }
        // A canonical numeric name suppresses ordinary lookup, even if
        // invalid or absent. The caller must consult the current buffer.
        if matches!(kind, ObjectKind::TypedArray { .. })
            && jillclimb_typed_index::classify(units)?.is_some()
        {
            return Err(Fault::Unsupported);
        }
        if let ObjectKind::Array { length, writable } = kind
            && units == LENGTH
        {
            return Ok(Some(length_descriptor(length, writable)));
        }
        if let ObjectKind::String(id) = kind {
            let text = self.string(id)?;
            if units == LENGTH {
                return Ok(Some(length_descriptor(encode(text.len())?, false)));
            }
            if let Some(index) = array_index(units)
                && let Some(unit) = text.get(offset(index)?)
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
        if let (ObjectKind::ModuleNamespace { mut exports, .. }, PropertyKey::String(name)) =
            (object.kind, key)
        {
            self.string(name)?;
            budget.charge(host, Resource::Fuel, 1)?;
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
            return Ok(PropertyRead::Absent);
        }
        if let Some(property) = self.locate(host, budget, id, object, key)? {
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
        let mut next = object.last;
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
            let Some(Descriptor {
                enumerable: true,
                kind,
                ..
            }) = property.descriptor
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
        let keys = self.own_keys(host, budget, id)?;
        self.key_count(host, budget, keys)
    }

    /// Supply a fresh backing shape. Typed integer indices precede
    /// ordinary names and symbols and have no own length property.
    pub async fn typed_keys(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        shape: jillclimb_typed_array::Buffer,
    ) -> Result<(usize, ViewKeys), Fault<H::Error>> {
        budget.charge_fuel(host, 1).await?;
        let object = self.object(id)?;
        let ObjectKind::TypedArray { view, .. } = object.kind else {
            return Err(Fault::InvalidState);
        };
        let units = encode(view.length(shape))?;
        let stored = StoredViewKeys {
            id,
            next: object.last,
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
        let mut keys = self.own_keys(host, budget, id)?;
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
        mut keys: OwnKeys,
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
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<OwnKeys, Fault<H::Error>> {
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
        let exports = if let ObjectKind::ModuleNamespace { exports, .. } = object.kind {
            exports
        } else {
            None
        };
        Ok(OwnKeys {
            id,
            exports,
            head: object.last,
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
        if let Entry::ForIn(_, _, claimed) | Entry::Argument { claimed, .. } = slot {
            return Ok(!core::mem::replace(claimed, true));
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
        let Entry::ForInKey(key, _) = self.slot(id.0)? else {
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
        let mut next = object.last;
        for expected in (0..length).rev() {
            budget.charge(host, Resource::Fuel, 1)?;
            let Some(index) = next else {
                return Ok(false);
            };
            let p = property(index)?;
            next = p.previous_for(id, index)?;
            if p.parameter.is_some() || p.array_index(slots, units)? != Some(expected) {
                return Ok(false);
            }
            let Some(Descriptor {
                kind: Kind::Data { value, .. },
                ..
            }) = p.descriptor
            else {
                return Ok(false);
            };
            self.check_value(value)?;
        }
        // Both passes use the same immutable slot view. No guest effects
        // intervene and the destination never contains observable storage.
        budget.charge(host, Resource::Fuel, window.len())?;
        let mut next = object.last;
        for dest in window.iter_mut().rev() {
            budget.check(host)?;
            let p = property(next.ok_or(Fault::InvalidState)?)?;
            let Some(Descriptor {
                kind: Kind::Data { value, .. },
                ..
            }) = p.descriptor
            else {
                return Err(Fault::InvalidState);
            };
            next = p.previous;
            *dest = value;
        }
        budget.check(host)?;
        Ok(true)
    }

    fn locate(
        &self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        object: Object,
        key: PropertyKey,
    ) -> Result<Option<Located>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        object.require_ordinary_methods()?;
        match key {
            PropertyKey::String(id) => {
                let units = self.string(id)?;
                // ArraySetLength and snapshot import exclude live own array
                // indices at or above length. Inherited indices may still exist.
                if let ObjectKind::Array { length, .. } = object.kind
                    && array_index(units).is_some_and(|index| index >= length)
                {
                    return Ok(None);
                }
                if let Some(descriptor) = self.virtual_property(object.kind, units)? {
                    return Ok(Some(Located {
                        index: None,
                        descriptor,
                    }));
                }
            }
            PropertyKey::Symbol(id) => {
                self.symbol(id)?;
            }
        }
        if object.last.is_none() {
            return Ok(None);
        }
        // Keep one checked view through lookup and mapped parameter reads.
        let slots = self.slots()?;
        let Some((index, found)) = Property::search(slots, owner, object.last, key, || {
            budget.charge(host, Resource::Fuel, 1)
        })?
        else {
            return Ok(None);
        };
        let mut current = *found;
        current.materialize(slots)?;
        Ok(Some(Located {
            index: Some(index),
            descriptor: current.descriptor.ok_or(Fault::InvalidState)?,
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
        let current = self.locate(host, budget, id, object, key)?;
        if matches!(object.kind, ObjectKind::Array { .. })
            && matches!(current, Some(Located { index: None, .. }))
        {
            return self.define_length(host, budget, id, object, descriptor);
        }
        self.check_descriptor(descriptor.complete())?;
        let updated = match descriptor.apply::<Infallible>(
            current.map(|p| p.descriptor),
            object.extensible,
            |a, b| Ok(a.same_value(b)),
        ) {
            Ok(Some(updated)) => updated,
            Ok(None) => return Ok(false),
            Err(never) => match never {},
        };
        if let Some(current) = current {
            if let Some(index) = current.index {
                self.update_property(host, budget, id, index, updated)?;
            } else {
                budget.check(host)?;
            }
            return Ok(true);
        }

        self.insert_property(host, budget, id, object, key, updated)
            .map_err(Fault::widen)
    }

    /// Installing a new property may update a writable virtual length.
    /// Publish both changes through one checked storage view.
    fn insert_property(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: ObjectId,
        mut object: Object,
        key: PropertyKey,
        updated: Descriptor,
    ) -> Result<bool, Fault<Infallible>> {
        let mut property = Property {
            owner: id,
            key,
            descriptor: Some(updated),
            parameter: None,
            previous: object.last,
            links: Links::EMPTY,
        };
        if let ObjectKind::Array { length, writable } = object.kind
            && let PropertyKey::String(name) = key
            && let Some(index) =
                array_index(self.string_view()?.get(name).ok_or(Fault::InvalidState)?)
            && index >= length
        {
            if !writable {
                return Ok(false);
            }
            let grown = index.checked_add(1).ok_or(Fault::Overflow)?;
            let units: &[u16] = self.units.read()?;
            let units = units.get(..self.cursor.units).ok_or(Fault::Capacity)?;
            let slots = self.slots.write()?;
            let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
            if property.grow_index(host, budget, slots, units, length, grown)? {
                return Ok(true);
            }
            object.kind = ObjectKind::Array {
                length: grown,
                writable,
            };
        } else {
            property.links = Property::links(self.slots()?, id, object.last, key, || {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
            })?;
        }
        object.last = Some(encode(self.cursor.slots)?);
        self.link_entry(host, budget, id, object, Entry::Property(property))?;
        Ok(true)
    }

    /// Publish the new list head and its storage in one checked write.
    fn link_entry(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: ObjectId,
        object: Object,
        entry: Entry,
    ) -> Result<(), Fault<Infallible>> {
        let index = self.cursor.slots;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let [obj, prop] = slots
            .get_disjoint_mut([offset(id.index())?, index])
            .map_err(|_| Fault::Capacity)?;
        budget.poll(host).map_err(Stop::fault)?;
        prop.0 = entry;
        obj.0 = Entry::Object(object);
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
        mut descriptor: Partial,
    ) -> Result<bool, Fault<H::Error>> {
        let ObjectKind::Array {
            length: old,
            writable,
        } = object.kind
        else {
            return Err(Fault::InvalidState);
        };
        let mut length = old;
        if let Change::Data {
            value: Some(value), ..
        } = &mut descriptor.change
        {
            let Value::Number(number) = *value else {
                return Err(Fault::Unsupported);
            };
            length = jillclimb_length::array_length(number).ok_or(Fault::InvalidState)?;
            // Canonicalize -0 before comparing an immutable length.
            *value = Value::Number(f64::from(length));
        }
        let current = length_descriptor(old, writable);
        let Some(updated) =
            descriptor.apply(Some(current), object.extensible, |a, b| Ok(a.same_value(b)))?
        else {
            return Ok(false);
        };
        let Kind::Data { writable, .. } = updated.kind else {
            return Err(Fault::InvalidState);
        };
        if length < old {
            // Array.prototype.pop deletes the last own index before setting
            // length. A one-element shrink across a hole needs no scan of
            // earlier properties or tombstones.
            let hole = length.checked_add(1) == Some(old)
                && match self.find_index(host, budget, length)? {
                    None => true,
                    Some(key) => self
                        .locate(host, budget, id, object, PropertyKey::String(key))?
                        .is_none(),
                };
            if !hole {
                return self.truncate(host, budget, id, length, writable);
            }
        }
        self.transition(host, budget, id, |_| {
            Ok(ObjectKind::Array { length, writable })
        })?;
        Ok(true)
    }

    /// `ArraySetLength` deletes indices in descending order. An ordinary
    /// array cannot observe intermediate deletion steps. Find the highest
    /// blocker first, then delete all indices above it without visiting holes.
    fn truncate(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        requested: u32,
        writable: bool,
    ) -> Result<bool, Fault<H::Error>> {
        let units: &[u16] = self.units.read()?;
        let units = units.get(..self.cursor.units).ok_or(Fault::Capacity)?;
        let slots = self.slots.write()?;
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let start = offset(id.index())?;
        let Entry::Object(mut object) = slots.get(start).ok_or(Fault::InvalidState)?.0 else {
            return Err(Fault::InvalidState);
        };
        let mut length = requested;
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 2)?;
            let Entry::Property(p) = slots.get(offset(index)?).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            next = p.previous_for(id, index)?;
            if let Some(n) = p.array_index(slots, units)?
                && n >= length
                && p.descriptor.is_some_and(|d| !d.configurable)
            {
                length = n.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        budget.check(host)?;
        // Preflight checked and charged both passes through this same view.
        // No keys or links change and no effects intervene during commit.
        let mut next = object.last;
        while let Some(index) = next {
            let pos = offset(index)?;
            let Entry::Property(mut p) = slots.get(pos).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            next = p.previous;
            if p.array_index(slots, units)?.is_some_and(|n| n >= length) {
                p.descriptor = None;
                slots.get_mut(pos).ok_or(Fault::InvalidState)?.0 = Entry::Property(p);
            }
        }
        object.kind = ObjectKind::Array { length, writable };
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
        let object = self.object(id)?;
        if matches!(object.kind, ObjectKind::ModuleNamespace { .. })
            && matches!(key, PropertyKey::String(_))
        {
            return Ok(!self.read_own(host, budget, id, key)?.is_present());
        }
        let Some(Located { index, descriptor }) = self.locate(host, budget, id, object, key)?
        else {
            return Ok(true);
        };
        if !descriptor.configurable {
            return Ok(false);
        }
        let index = index.ok_or(Fault::InvalidState)?;
        let property = self.property_mut(id, index)?;
        budget.check(host)?;
        property.descriptor = None;
        property.parameter = None;
        Ok(true)
    }

    /// Link a newly created arguments index to a parameter cell. The cell
    /// remains live for closures even when the index is deleted or detached.
    pub fn map_parameter(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        key: StringId,
        scope: u32,
    ) -> Result<ParameterId, Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        let object = self.object(owner)?;
        if scope == 0
            || !matches!(object.kind, ObjectKind::Arguments { mapped: true })
            || array_index(self.string(key)?).is_none()
        {
            return Err(Fault::InvalidState);
        }
        let Some(Located {
            index: Some(index),
            descriptor,
        }) = self.locate(host, budget, owner, object, PropertyKey::String(key))?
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
        self.writable(pos)?;
        let end = self.cursor.slots;
        let id = ParameterId::new(encode(end)?).ok_or(Fault::InvalidState)?;
        let count = self
            .cursor
            .parameters
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        let next = end.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let [slot, cell] = slots
            .get_disjoint_mut([pos, end])
            .map_err(|_| Fault::Capacity)?;
        let Entry::Property(property) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        if property.owner != owner || property.parameter.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        cell.0 = Entry::Parameter(
            Parameter {
                property: index,
                scope,
                value,
            },
            None,
        );
        property.parameter = Some(id);
        self.cursor.parameters = count;
        self.cursor.slots = next;
        Ok(id)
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
        batch.set_kind(
            object,
            ObjectKind::ModuleNamespace {
                program,
                exports: None,
            },
        )?;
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
        budget.charge(host, Resource::Fuel, 1)?;
        self.writable(offset(owner.index())?)?;
        let ObjectKind::ModuleNamespace { program, exports } = self.kind(owner)? else {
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
        let id = encode(index)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.available_slots()?;
        let [object, entry] = slots
            .get_disjoint_mut([offset(owner.index())?, index])
            .map_err(|_| Fault::Capacity)?;
        let Entry::Object(object) = &mut object.0 else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        entry.0 = Entry::Namespace(jillclimb_namespace::Export {
            owner,
            name,
            target,
            next: exports,
        });
        object.kind = ObjectKind::ModuleNamespace {
            program,
            exports: Some(id),
        };
        self.cursor.slots = next;
        Ok(())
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
        let Entry::Namespace(entry) = self.slot(index)? else {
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
        let Entry::Export { value, .. } = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(value)
    }

    pub fn export_owner(&self, id: ExportId) -> Result<u32, Fault<H::Error>> {
        let Entry::Export { owner, .. } = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(owner)
    }

    /// Only the lexical environment authorizes initialization and assignment.
    pub fn set_export(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ExportId,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.check_value(value)?;
        let Entry::Export { value: current, .. } = self.slot_mut(offset(id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        *current = Some(value);
        Ok(())
    }

    /// Every cell, including detached ones, must have a unique binding.
    pub const fn parameter_count(&self) -> u32 {
        self.cursor.parameters
    }

    /// Check permanent provenance independently of the mutable descriptor.
    pub fn parameter_site(&self, id: ParameterId) -> Result<ParameterSite, Fault<H::Error>> {
        let Entry::Parameter(cell, _) = self.slot(id.index())? else {
            return Err(Fault::InvalidState);
        };
        let Entry::Property(p) = self.slot(cell.property)? else {
            return Err(Fault::InvalidState);
        };
        let index = p
            .array_index(self.slots()?, self.units()?)?
            .ok_or(Fault::InvalidState)?;
        Ok(ParameterSite {
            scope: cell.scope,
            owner: p.owner,
            index,
        })
    }

    /// A single unresolved alias is enough to start checking a function.
    pub fn pending_parameter(&self, slot: u32) -> Result<Option<(u32, u32)>, Fault<H::Error>> {
        let Entry::Parameter(
            _,
            Some(Alias {
                key: [_, program, function],
                checked: false,
                ..
            }),
        ) = self.slot(slot)?
        else {
            return Ok(None);
        };
        Ok(Some((program, function)))
    }

    pub fn parameter(&self, id: ParameterId) -> Result<Value, Fault<H::Error>> {
        parameter(self.slots()?, id)
    }

    pub fn set_parameter(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ParameterId,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.check_value(value)?;
        let Entry::Parameter(current, _) = self.slot_mut(offset(id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        current.value = value;
        Ok(())
    }

    /// Apply an already compatible descriptor per ECMA-262 §10.4.4.
    /// A final data write updates the cell even if it also detaches it.
    fn update_property(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        index: u32,
        descriptor: Descriptor,
    ) -> Result<(), Fault<H::Error>> {
        let property = self.property_mut(owner, index)?;
        let Some(id) = property.parameter else {
            budget.check(host)?;
            property.descriptor = Some(descriptor);
            return Ok(());
        };
        let pos = offset(id.index())?;
        self.writable(pos)?;
        let slots = self.slots.write()?;
        let [slot, cell] = slots
            .get_disjoint_mut([offset(index)?, pos])
            .map_err(|_| Fault::Capacity)?;
        let (Entry::Property(property), Entry::Parameter(current, _)) = (&mut slot.0, &mut cell.0)
        else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        match descriptor.kind {
            Kind::Data { value, writable } => {
                current.value = value;
                if !writable {
                    property.parameter = None;
                }
            }
            Kind::Accessor { .. } => property.parameter = None,
        }
        property.descriptor = Some(descriptor);
        Ok(())
    }

    fn property_mut(
        &mut self,
        owner: ObjectId,
        index: u32,
    ) -> Result<&mut Property, Fault<H::Error>> {
        self.writable(offset(owner.index())?)?;
        let Entry::Property(property) = self.slot_mut(offset(index)?)? else {
            return Err(Fault::InvalidState);
        };
        if property.owner != owner {
            return Err(Fault::InvalidState);
        }
        Ok(property)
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
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult {
        if self.has_work() || self.floor.is_some() || self.cursor.replacements != 0 {
            return Err(Fault::InvalidState);
        }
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
            match slot.0 {
                Entry::Root(_)
                | Entry::CompactRoots(_)
                | Entry::Realm(_)
                | Entry::RegisteredSymbol(..)
                | Entry::RegExpHead(_)
                | Entry::RegExpTail(_) => {
                    gc.index(Space::Heap, id)?;
                }
                Entry::Template { site, .. } => {
                    gc.attach(Space::Heap, id, Space::Program, site.program)?
                }
                Entry::Property(p) if p.descriptor.is_some() => {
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
                | Entry::BoundArgument(_)
                | Entry::JointItem(..)
                | Entry::Argument { .. }
                | Entry::DurationTail(_)
                | Entry::FinalizationCell { .. }
                | Entry::String { .. }
                | Entry::Symbol(_)
                | Entry::Resource { .. }
                | Entry::Property(_)
                | Entry::Namespace(_)
                | Entry::Parameter(..)
                | Entry::Private(..)
                | Entry::Export { .. }
                | Entry::ForIn(..)
                | Entry::ForInKey(..) => {}
            }
        }
        Ok(())
    }

    pub fn gc_visit(&mut self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        let mut entry = self.slot(id)?;
        if let Entry::Property(property) = &mut entry {
            property.materialize(self.slots()?)?;
        }
        entry.trace(id, gc)
    }

    /// Rebuild lookup chains in allocation order. A detached parameter can
    /// keep its deleted property alive, but ordinary tombstones are omitted.
    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, _budget: &mut Budget) -> GcResult {
        let mut cursor = self.cursor;
        cursor.slots = 0;
        cursor.parameters = 0;
        cursor.last_string = None;
        cursor.roots = StringRoots::EMPTY;
        cursor.last_template = None;
        cursor.last_field = None;
        if cursor.realm != RealmId::PRIMARY {
            cursor.realm = RealmId::new(gc.index(Space::Heap, cursor.realm.index())?);
        }
        if let Some(scope) = &mut cursor.last_global {
            trace_nonzero(gc, Space::Environment, scope)?;
        }
        let slots = self
            .slots
            .write()?
            .get_mut(..self.cursor.slots)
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
            let mut entry = slots.get(old).ok_or(Fault::Capacity)?.0;
            // An attached parameter follows its property and still
            // contains the current guest value at its original index.
            if let Entry::Property(property) = &mut entry {
                property.materialize(slots)?;
            }
            entry.trace(id, gc)?;
            match &mut entry {
                Entry::Object(object) => object.last = None,
                Entry::Property(property) => {
                    let slot = slots
                        .get_mut(offset(property.owner.index())?)
                        .ok_or(Fault::InvalidState)?;
                    let Entry::Object(owner) = &mut slot.0 else {
                        return Err(Fault::InvalidState);
                    };
                    property.previous = owner.last.replace(dest);
                    property.links = Property::links(
                        slots,
                        property.owner,
                        property.previous,
                        property.key,
                        || gc.check(),
                    )?;
                }
                Entry::ClassField(link) => link.previous = cursor.last_field.replace(dest),
                Entry::Template { previous, .. } => *previous = cursor.last_template.replace(dest),
                Entry::Parameter(..) => {
                    cursor.parameters = cursor.parameters.checked_add(1).ok_or(Fault::Overflow)?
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
                | Entry::Realm(_)
                | Entry::BoundReceiver { .. }
                | Entry::BoundArgument(_)
                | Entry::JointItem(..)
                | Entry::Argument { .. }
                | Entry::RegExpHead(_)
                | Entry::RegExpTail(_)
                | Entry::DurationTail(_)
                | Entry::FinalizationCell { .. }
                | Entry::String { .. }
                | Entry::Symbol(_)
                | Entry::RegisteredSymbol(..)
                | Entry::Resource { .. }
                | Entry::Namespace(_)
                | Entry::Private(..)
                | Entry::Export { .. }
                | Entry::ForIn(..)
                | Entry::ForInKey(..) => {}
            }
            slots.get_mut(cursor.slots).ok_or(Fault::Capacity)?.0 = entry;
            cursor.slots = cursor.slots.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let live = slots.get_mut(..cursor.slots).ok_or(Fault::Capacity)?;
        let units = self
            .units
            .write()?
            .get_mut(..cursor.units)
            .ok_or(Fault::Capacity)?;
        compact_strings(live, units, &mut cursor, gc)?;
        self.cursor = cursor;
        Ok(())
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
                Entry::FinalizationCell { owner, cell, .. } => {
                    Record::FinalizationCell(owner, cell)
                }
                Entry::ForIn(state, ..) => Record::ForIn(state.object),
                Entry::Argument { item, .. } => {
                    Record::Argument(item.map(|(previous, value)| (previous.0, value)))
                }
                Entry::ForInKey(key, _) => {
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
                Entry::Export { owner, value } => Record::Export { owner, value },
                Entry::Namespace(row) => Record::Namespace {
                    owner: row.owner,
                    name: row.name,
                    target: row.target,
                },
                Entry::Parameter(cell, _) => {
                    let Some(HeapSlot(Entry::Property(p))) = slots.get(offset(cell.property)?)
                    else {
                        return Err(Fault::InvalidState.into());
                    };
                    let id = encode(index)?;
                    Record::Parameter {
                        cell,
                        attached: p.parameter.is_some_and(|link| link.index() == id),
                    }
                }
                Entry::Template { site, value, .. } => Record::Template {
                    program: site.program,
                    target: site.target,
                    cooked: value,
                },
                Entry::Root(root) => Record::Root(root),
                Entry::CompactRoots([root, ..]) => Record::CompactRoot(root),
                Entry::Realm(scope) => Record::Realm(scope),
                Entry::BoundReceiver {
                    receiver: value, ..
                }
                | Entry::BoundArgument(value) => Record::BoundArgument(value),
                Entry::RegExpHead(head) => Record::RegExpHead(head),
                Entry::RegExpTail(tail) => Record::RegExpTail(tail),
                Entry::DurationTail(fields) => Record::DurationTail(fields),
                Entry::JointItem(item, _) => Record::JointItem(item),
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
                Entry::Symbol(id) => Record::Symbol(id),
                Entry::RegisteredSymbol(name, _) => Record::RegisteredSymbol(name),
                Entry::Resource { root, action, .. } => Record::Resource { root, action },
                Entry::Object(obj) => Record::Object {
                    realm: obj.realm,
                    kind: obj.kind,
                    prototype: obj.prototype,
                    extensible: obj.extensible,
                },
                Entry::Property(mut p) => {
                    p.materialize(slots)?;
                    Record::Property {
                        owner: p.owner,
                        key: p.key,
                        descriptor: p.descriptor,
                    }
                }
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
    ) -> impl Future<Output = Result<Self, SnapshotError<H::Error, R::Error>>>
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
    ) -> impl Future<Output = Result<Self, SnapshotError<H::Error, R::Error>>>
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
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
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
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let mut heap = Self::new();
        if slots != 0 {
            let buffer =
                pin!(memory.extend_storage(host, slots, || host.heap_slots(slots))).await?;
            heap.slots = Storage::accepted(buffer, slots);
        }
        if units != 0 {
            let buffer =
                pin!(memory.extend_storage(host, units, || host.string_units(units))).await?;
            heap.units = Storage::accepted(buffer, units);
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
                    if namespaces.last.is_none() || owner == 0 {
                        return Err(SnapshotError::Invalid);
                    }
                    Entry::Export { owner, value }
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
                    self.argument_entry(item.map(|(id, value)| (ArgumentList(id), value)))?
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
                            receiver: value,
                            base: self.constructor_target(target)?,
                        }
                    } else {
                        Entry::BoundArgument(value)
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
                Record::ForIn(object) => Entry::ForIn(ForIn::new(object), None, false),
                Record::ForInKey { owner, name, role } => {
                    self.read_for_in_key(input, &mut for_in_keys, ForInId(owner), name, role)?
                }
                Record::Parameter { cell, attached } => {
                    if !linked {
                        return Err(SnapshotError::Invalid);
                    }
                    self.read_parameter(cell, attached, &mut parameter_group)?
                }
                Record::Root(id) => Entry::Root(id),
                Record::CompactRoot(id) => Entry::CompactRoots([id, None, None, None]),
                Record::Realm(scope) => {
                    if !linked || self.cursor.last_global.is_some_and(|prior| prior >= scope) {
                        return Err(SnapshotError::Invalid);
                    }
                    self.cursor.last_global = Some(scope);
                    Entry::Realm(scope)
                }
                Record::RegExpHead(head) => Entry::RegExpHead(head),
                Record::RegExpTail(tail) => Entry::RegExpTail(tail),
                Record::DurationTail(fields) => Entry::DurationTail(fields),
                Record::String { end } | Record::StringAppend { end } => {
                    let append = matches!(record, Record::StringAppend { .. });
                    self.read_string(input, slot, end, unit_count, append, first_view.is_some())?
                }
                Record::StringView { start, end } => {
                    if offset(end)? > self.cursor.units || end.saturating_sub(start) <= 1 {
                        return Err(SnapshotError::Invalid);
                    }
                    // Later appends may inherit this view’s digest. Compute
                    // all those ranges together once the slots are known.
                    first_view.get_or_insert((slot, self.cursor.units));
                    self.cursor.last_string = Some(StringId::new(slot));
                    Entry::Unindexed(PendingString::new(start, end))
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
                    if let Some(id) = self.cursor.last_string
                        && let Entry::Unindexed(prefix) = self.slot(id.index())?
                        && prefix.start == start
                        && offset(prefix.end)? == self.cursor.units
                    {
                        return Err(SnapshotError::Invalid);
                    }
                    first_view.get_or_insert((slot, self.cursor.units));
                    self.cursor.units = frontier;
                    self.cursor.last_string = Some(StringId::new(slot));
                    Entry::Unindexed(PendingString::new(start, end))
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
                    Entry::Symbol(id)
                }
                Record::RegisteredSymbol(id) => {
                    self.string(id)?;
                    let proof = registrations.insert(self, input, [id.index(), 0, 0], None)?;
                    Entry::RegisteredSymbol(id, proof)
                }
                Record::Resource { root, action } => {
                    if let Action::Adopt { value, .. } = action {
                        // The append-only prefix contains every realm that
                        // could register the closure. Neither the stack nor
                        // the callback identifies the borrowed adopt method.
                        if input.legacy_realms() && self.has_secondary() {
                            return Err(SnapshotRecordError::MissingRegistrationRealm.into());
                        }
                        check_bigint(value, &external)?;
                    }
                    let (entry, list) = self.resource_entry(root, action)?;
                    self.set_kind(root, ObjectKind::DisposableStack(Stack::Original(list)))?;
                    entry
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
                    let object = Object {
                        realm,
                        kind,
                        prototype,
                        state: ObjectState::Unchecked,
                        restore_link: realm.index(),
                        extensible,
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
                    let previous = self.object_mut(owner)?.last.replace(slot);
                    Entry::Property(Property {
                        owner,
                        key,
                        descriptor,
                        previous,
                        links,
                        parameter: None,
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
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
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
            if let Some(realm) = realm {
                object.restore_link = realm.index();
                object.state = ObjectState::Checked;
            } else {
                object.state = ObjectState::Revoked;
            }
        }
        Ok(())
    }

    /// Only valid while linking the ready queue, before guest code can
    /// revoke a proxy. Internal await handlers need a separate source check.
    pub fn indexed_job_realm(&self, target: ObjectId) -> Result<Option<RealmId>, Fault<H::Error>> {
        let object = self.object(target)?;
        Ok(match object.state {
            ObjectState::Revoked => None,
            ObjectState::Checked => Some(RealmId::new(object.restore_link)),
            ObjectState::Visiting | ObjectState::Unchecked => return Err(Fault::InvalidState),
        })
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
                match object.state {
                    ObjectState::Checked => break,
                    ObjectState::Revoked => {
                        return Err(SnapshotError::Invalid);
                    }
                    ObjectState::Visiting => return Err(SnapshotError::Invalid),
                    ObjectState::Unchecked => object.state = ObjectState::Visiting,
                }
                input.check()?;
                let Some(parent) = object.prototype else {
                    break;
                };
                current = offset(parent.index())?;
            }
            current = root;
            while let Some(HeapSlot(Entry::Object(object))) = slots.get_mut(current) {
                if !matches!(object.state, ObjectState::Visiting) {
                    break;
                }
                input.check()?;
                object.state = ObjectState::Checked;
                let Some(parent) = object.prototype else {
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
                    output: Some(callbacks),
                    ..
                },
            ..
        }) = entry
        {
            // Only earlier slots are visible. Job restore reopens the
            // result after checking every possible request owner.
            self.reserve_result(callbacks)
                .map_err(SnapshotError::link)?;
        }
        if let Entry::Object(Object {
            kind: ObjectKind::DisposableStack(Stack::Moved(root)),
            ..
        }) = entry
        {
            let list = self.disposable_list(root)?.transferred(ObjectId::new(slot));
            self.set_kind(root, ObjectKind::DisposableStack(Stack::Original(list)))?;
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
            let Some(mut index) = hash.rebuild(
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
            roots.insert(StringId::new(at), &mut index, growth, text.len());
            HeapSlot::link_string(self.slots.write()?, &index, StringId::new(at))?;
            *self.slot_mut(offset(at)?)? = Entry::String {
                start,
                end,
                index,
                validated: Validation::default(),
            };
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
        append: bool,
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
        let (start, mut hash) = if append {
            let id = self.cursor.last_string.ok_or(SnapshotError::Invalid)?;
            let Entry::Unindexed(prefix) = self.slot(id.index())? else {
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
        self.cursor.last_string = Some(StringId::new(slot));
        self.cursor.units = limit;
        Ok(Entry::Unindexed(PendingString {
            hash,
            ..PendingString::new(start, end)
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
                Entry::Realm(_) => {
                    realm = RealmId::new(encode(index.checked_add(1).ok_or(Fault::Overflow)?)?);
                    self.check_intrinsics(&mut input.traversal(), realm)?;
                }
                Entry::Root(Some(id)) | Entry::CompactRoots([Some(id), ..]) => {
                    self.check_root(input, realm, index, id)?
                }
                Entry::Export {
                    value: Some(value), ..
                } => {
                    check_bigint(value, external)?;
                    self.check_value(value)?;
                }
                Entry::RegExpHead(_) => {
                    let owner = index.checked_sub(1).ok_or(SnapshotError::Invalid)?;
                    let ctor = ObjectId::new(encode(owner)?);
                    if self.intrinsic_in(self.realm_of(ctor)?, Intrinsic::RegExp)? != ctor {
                        return Err(SnapshotError::Invalid);
                    }
                    input.check()?;
                    if !self
                        .history_of(ctor)?
                        .valid(|id| self.string(id).map(<[u16]>::len))?
                    {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::RegExpTail(_) => {
                    let before = index.checked_sub(1).ok_or(SnapshotError::Invalid)?;
                    if !matches!(self.slot(encode(before)?)?, Entry::RegExpHead(_)) {
                        return Err(SnapshotError::Invalid);
                    }
                }
                Entry::Object(object) => {
                    segment_iterators |= matches!(object.kind, ObjectKind::SegmentIterator { .. });
                    self.check_object(input, encode(index)?, object, external)?
                }
                Entry::Property(Property {
                    descriptor: Some(d),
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
                Entry::ForInKey(key, _) => {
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
                    Member::Own(element) | Member::Definition(element) => {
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
                Entry::Parameter(cell, _) => {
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
                Entry::Root(None)
                | Entry::CompactRoots([None, ..])
                | Entry::Export { value: None, .. }
                | Entry::Namespace(_)
                | Entry::ClassField(_)
                | Entry::Argument { .. }
                | Entry::DurationTail(_)
                | Entry::FinalizationCell { .. }
                | Entry::BoundReceiver { .. }
                | Entry::BoundArgument(_)
                | Entry::Template { .. }
                | Entry::JointItem(..)
                | Entry::String { .. }
                | Entry::Symbol(_)
                | Entry::RegisteredSymbol(_, _)
                | Entry::Resource { .. }
                | Entry::Property(_) => {}
            }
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
            || p.parameter.is_some()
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
        if attached {
            let Some(Descriptor {
                kind:
                    Kind::Data {
                        writable: true,
                        value,
                    },
                ..
            }) = p.descriptor
            else {
                return Err(Fault::InvalidState);
            };
            if !value.same_value(cell.value) {
                return Err(Fault::InvalidState);
            }
            let id = ParameterId::new(index).ok_or(Fault::InvalidState)?;
            self.property_mut(p.owner, cell.property)?.parameter = Some(id);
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
        Ok(Entry::Parameter(cell, None))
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
                kind: ObjectKind::ModuleNamespace { program, exports },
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
                exports,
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
                exports,
                last,
                private,
            } = *entry
            {
                *entry = Entry::Object(Object {
                    realm: RealmId::PRIMARY,
                    kind: ObjectKind::ModuleNamespace { program, exports },
                    prototype: None,
                    state: ObjectState::Unchecked,
                    restore_link: RealmId::PRIMARY.index(),
                    extensible: false,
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
        let ObjectKind::ModuleNamespace { program, exports } = self.kind(owner)? else {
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
        let index = encode(self.cursor.slots)?;
        self.object_mut(owner)?.kind = ObjectKind::ModuleNamespace {
            program,
            exports: Some(index),
        };
        Ok(Entry::Namespace(jillclimb_namespace::Export {
            owner,
            name,
            target,
            next: exports,
        }))
    }

    /// The sole ordinary property is installed with the namespace shell.
    /// Guest string keys always resolve through the immutable exports list.
    fn check_namespace_tag(&self, index: u32, object: Object) -> Result<(), Fault<H::Error>> {
        let last = object.last.ok_or(Fault::InvalidState)?;
        if index.checked_add(1) != Some(last) {
            return Err(Fault::InvalidState);
        }
        let Entry::Property(Property {
            owner,
            key: PropertyKey::Symbol(symbol),
            descriptor:
                Some(Descriptor {
                    enumerable: false,
                    configurable: false,
                    kind:
                        Kind::Data {
                            value: Value::String(tag),
                            writable: false,
                        },
                }),
            previous: None,
            parameter: None,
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
        if let Cell::Registered { target, held, .. } = cell {
            if self.weak_target(target.value())?.is_none() {
                return Err(SnapshotError::Invalid);
            }
            check_bigint(held, external)?;
            self.check_value(held)?;
        }
        let index = encode(self.cursor.slots)?;
        let ObjectKind::FinalizationRegistry { last, .. } = &mut self.object_mut(owner)?.kind
        else {
            return Err(SnapshotError::Invalid);
        };
        Ok(Entry::FinalizationCell {
            owner,
            previous: last.replace(index),
            cell,
        })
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
        Ok(Entry::Private(link, proof))
    }

    /// The first closure precedes its definition. A complementary
    /// accessor can be attached later, but must be a distinct closure.
    fn check_method(
        &self,
        index: u32,
        class: ObjectId,
        element: PrivateElement,
        purpose: ClassMember,
    ) -> Result<(), Fault<H::Error>> {
        if matches!(element, PrivateElement::Accessor { get, set } if get == set) {
            return Err(Fault::InvalidState);
        }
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
        &self,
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
        let Entry::ForIn(mut state, mut pending_tail, _) = self.slot(owner.0)? else {
            return Err(SnapshotError::Invalid);
        };
        self.string(name)?;
        let id = ForInKeyId(encode(self.cursor.slots)?);
        let replay = state.replay(id, role).ok_or(SnapshotError::Invalid)?;
        let Replay::Insert(list, head) = replay else {
            let (key, _) = ForInKey::insert(owner, ForInList::Pending, name, None);
            return Ok(Entry::ForInKey(key, Proof::default()));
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
            let Entry::ForInKey(previous, _) = self.slot_mut(offset(tail.0)?)? else {
                return Err(SnapshotError::Invalid);
            };
            previous.next = Some(id);
        }
        *self.slot_mut(offset(owner.0)?)? = Entry::ForIn(state, pending_tail, false);
        Ok(Entry::ForInKey(key, proof))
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
            let mut cooked_keys = cooked_array.last;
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
                || cooked_array.prototype != prototype
                || raw_array.prototype != prototype
                || cooked_array.extensible
                || raw_array.extensible
                || cooked_array.last.is_some_and(|p| p >= slot)
                || raw_array.last.is_some_and(|p| p >= slot)
            {
                return Err(SnapshotError::Invalid);
            }
            let mut raw_keys = raw_array.last;
            for index in (0..length).rev() {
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
                        index,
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
        index: Option<u32>,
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
        let Some(Descriptor {
            configurable: false,
            enumerable,
            kind: Kind::Data {
                value,
                writable: false,
            },
        }) = row.descriptor
        else {
            return Err(SnapshotError::Invalid);
        };
        if !valid || row.parameter.is_some() || enumerable != index.is_some() {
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
            } else if let ObjectKind::Builtin(b) = kind {
                b.original() == Some(name)
                    && (name != Intrinsic::ThrowTypeError || !self.extensible(id)?)
            } else {
                matches!(kind, ObjectKind::Ordinary)
            };
            if !valid {
                return Err(SnapshotError::Invalid);
            }
        }
        for &builtin in Builtin::ALL {
            work.check().map_err(Stop::fault)?;
            let Some(name) = builtin.original() else {
                continue;
            };
            if self.kind(self.intrinsic_in(realm, name)?)? != ObjectKind::Builtin(builtin) {
                return Err(SnapshotError::Invalid);
            }
        }
        Ok(())
    }

    fn check_root<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        realm: RealmId,
        index: usize,
        id: u32,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let first = offset(realm.index())?;
        // Owner equality separates different tables. Within this fixed-size
        // table every original object and well-known symbol must be distinct.
        for slot in self
            .slots()?
            .get(first..index)
            .ok_or(SnapshotError::Invalid)?
        {
            input.check()?;
            if matches!(slot.0,Entry::Root(Some(prior)) | Entry::CompactRoots([Some(prior), ..]) if prior==id)
            {
                return Err(SnapshotError::Invalid);
            }
        }
        let index = index.checked_sub(first).ok_or(SnapshotError::Invalid)?;
        self.check_root_value(realm, index, id)
    }

    fn check_root_value<C>(
        &self,
        realm: RealmId,
        index: usize,
        id: u32,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let count = self.intrinsic_count(realm)?;
        if let Some(name) = Intrinsic::ALL.get(index).filter(|_| index < count) {
            let object = self.object(ObjectId::new(id))?;
            if object.realm != realm {
                return Err(SnapshotError::Invalid);
            }
            if *name == Intrinsic::RegExp {
                if object.kind
                    != ObjectKind::Builtin(Builtin::RegExp(
                        jillclimb_intrinsic::RegExpMethod::Constructor,
                    ))
                {
                    return Err(SnapshotError::Invalid);
                }
                self.history_of(ObjectId::new(id))?;
            }
            if *name == Intrinsic::ObjectPrototype && object.prototype.is_some() {
                return Err(SnapshotError::Invalid);
            }
        } else {
            let i = index.checked_sub(count).ok_or(SnapshotError::Invalid)?;
            let symbol = WellKnownSymbol::ALL.get(i).ok_or(SnapshotError::Invalid)?;
            let Entry::Symbol(Some(description)) = self.slot(id)? else {
                return Err(SnapshotError::Invalid);
            };
            let desc = self.string(description)?;
            if !desc.iter().copied().eq(symbol.description().encode_utf16()) {
                return Err(SnapshotError::Invalid);
            }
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
        if let Some(parent) = object.prototype {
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
            | ObjectKind::HostFunction(None)
            | ObjectKind::KeyedHostFunction { service: None, .. }
            | ObjectKind::HtmlDda(None)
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
                self.object(id)?;
            }
            ObjectKind::WeakRef(target) => {
                if target.index() >= index || self.weak_target(target.value())?.is_none() {
                    return Err(SnapshotError::Invalid);
                }
            }
            ObjectKind::FinalizationRegistry {
                cleanup: target, ..
            }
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
                if object.prototype.is_some() || object.last.is_some() || !object.extensible {
                    return Err(SnapshotError::Invalid);
                }
                return SnapshotError::require_link(
                    self.proxy_links(index, slots, object.kind.is_callable())
                        .map_err(Fault::widen),
                );
            }
            ObjectKind::ProxyRevoker(link) => {
                return SnapshotError::require_link(
                    self.revoker_link(index, link).map_err(Fault::widen),
                );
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
                let text = self.string(string)?;
                let (left, right) = text.split_at_checked(index).ok_or(SnapshotError::Invalid)?;
                if matches!(
                    (left.last(), right.first()),
                    (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff))
                ) {
                    return Err(SnapshotError::Invalid);
                }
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
                Segments::from_slots(self.string(locale)?, self.string(granularity)?)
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
                return self.check_permanent(input, object, &b"lastIndex".map(u16::from), |kind| {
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
            ObjectKind::HostFunction(Some(_))
            | ObjectKind::KeyedHostFunction {
                service: Some(_), ..
            }
            | ObjectKind::HtmlDda(Some(_)) => {
                return Err(SnapshotError::Invalid);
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
            self.kind_compact(binding)?,
            ObjectKind::HostFunction(_) | ObjectKind::KeyedHostFunction { .. }
        ))
    }

    /// The VM separately checks constructor eligibility, including indirect
    /// bound targets. A revoked proxy still needs its adjacent cleared revoker.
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
            if previous.0 >= index {
                return Ok(false);
            }
            index = previous.0;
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
            let next = active.next.ok_or(SnapshotError::Invalid)?;
            if !self.kind(next)?.is_callable() {
                return Err(SnapshotError::Invalid);
            }
        } else if joint.state == GeneratorState::SuspendedYield {
            let mut live = false;
            for i in 0..joint.count {
                input.check()?;
                if !self.joint_item(ObjectId::new(index), i)?.done {
                    live = true;
                    break;
                }
            }
            if !live {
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
                    restore_link,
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
        let mut replay = None;
        while next != u32::MAX {
            let boundary = SegmentBoundary::read(self.slots()?, next)?;
            let [text, locale, granularity] = boundary.source.map(StringId::new);
            let cursor = if let Some((source, cursor)) = replay
                && boundary.source == source
            {
                cursor
            } else {
                Segments::from_slots(self.string(locale)?, self.string(granularity)?)
                    .ok_or(SnapshotError::Invalid)?
            };
            let cursor = cursor
                .at_boundary(self.string(text)?, boundary.index, || input.check())?
                .ok_or(SnapshotError::Invalid)?;
            replay = Some((boundary.source, cursor));
            let object = self.object_mut(ObjectId::new(next))?;
            next = object.restore_link;
            object.restore_link = object.realm.index();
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
        match jillclimb_canonical_tag::is_canonical(text, || input.check()) {
            Ok(true) => {}
            Ok(false) => return Err(SnapshotError::Invalid),
            Err(jillclimb_canonical_tag::Error::Step(error)) => return Err(error),
            Err(jillclimb_canonical_tag::Error::Overflow) => return Err(Fault::Overflow.into()),
            Err(jillclimb_canonical_tag::Error::Capacity) => return Err(Fault::Capacity.into()),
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
        let mut next = object.last;
        while let Some(slot) = next {
            input.check()?;
            let Entry::Property(property) = self.slot(slot)? else {
                return Err(SnapshotError::Invalid);
            };
            next = property.previous_for(ObjectId::new(index), slot)?;
            if let PropertyKey::String(key) = property.key
                && self.string(key)? == b"prototype".map(u16::from)
                && let Some(Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind:
                        Kind::Data {
                            value: Value::Object(prototype),
                            writable: false,
                        },
                }) = property.descriptor
                && home == prototype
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
        let mut next = object.last;
        while let Some(index) = next {
            input.check()?;
            let Entry::Property(property) = self.slot(index)? else {
                return Err(SnapshotError::Invalid);
            };
            if let PropertyKey::String(key) = property.key
                && self.string(key)? == name
                && let Some(Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind,
                }) = property.descriptor
                && valid(kind)
            {
                return Ok(());
            }
            next = property.previous;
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
        let Entry::Symbol(Some(description)) = self.slot(fallback.index())? else {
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
            descriptor:
                Some(Descriptor {
                    configurable: false,
                    enumerable: true,
                    kind:
                        Kind::Data {
                            value: Value::String(text),
                            writable: false,
                        },
                }),
            previous: None,
            ..
        }) = self.slot(object.last.ok_or(SnapshotError::Invalid)?)?
        else {
            return Err(SnapshotError::Invalid);
        };
        if object.extensible
            || object.prototype.is_some()
            || self.string(key)? != b"rawJSON".map(u16::from)
        {
            return Err(SnapshotError::Invalid);
        }
        // Only the immutable spelling is shared; every wrapper must
        // still pass the descriptor and integrity checks above.
        // Single units are immediate handles, not heap slots.
        let stored = text.index() < jillclimb_string_unit::BASE;
        if stored && self.validation(text)?.scratch & Validation::RAW_JSON != 0 {
            return Ok(());
        }
        jillclimb_json::raw(self.string(text)?, || input.check()).map_err(|e| match e {
            jillclimb_json::ParseError::Syntax(_) => SnapshotError::Invalid,
            jillclimb_json::ParseError::Interrupted(e) => e,
            jillclimb_json::ParseError::Capacity => Fault::Capacity.into(),
            jillclimb_json::ParseError::Overflow => SnapshotError::from(Fault::Overflow),
        })?;
        if stored {
            self.validation(text)?.scratch |= Validation::RAW_JSON;
        }
        Ok(())
    }

    /// Only for a staged restore: the caller must check the first
    /// occurrence of each pattern or discard the entire heap.
    pub fn claim_pattern(
        &mut self,
        source: StringId,
        (mode, bit): (usize, u8),
    ) -> Result<bool, Fault<H::Error>> {
        // Single-unit patterns are immediate and constant-sized.
        if source.index() >= jillclimb_string_unit::BASE {
            return Ok(true);
        }
        let validated = self.validation(source)?;
        let mut bytes = validated.scratch.to_le_bytes();
        let word = bytes
            .get_mut(..Validation::PATTERN_MODES)
            .and_then(|modes| modes.get_mut(mode))
            .ok_or(Fault::InvalidState)?;
        let first = *word & bit == 0;
        *word |= bit;
        validated.scratch = u32::from_le_bytes(bytes);
        Ok(first)
    }

    fn validation(&mut self, id: StringId) -> Result<&mut Validation, Fault<H::Error>> {
        let Entry::String { validated, .. } = self.slot_mut(offset(id.index())?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(validated)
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
                    && (units == LENGTH || live && array_index(units).is_some_and(|i| i >= length))
                {
                    return Err(SnapshotError::Invalid);
                }
                if let ObjectKind::String(text) = object.kind {
                    let length = encode(self.string(text)?.len())?;
                    if units == LENGTH || array_index(units).is_some_and(|i| i < length) {
                        return Err(SnapshotError::Invalid);
                    }
                }
            }
            PropertyKey::Symbol(id) => {
                self.symbol(id)?;
            }
        }
        let slots = self.slots()?;
        if Property::search(slots, owner, object.last, key, || input.check())?.is_some() {
            return Err(SnapshotError::Invalid);
        }
        Property::links(slots, owner, object.last, key, || input.check())
    }
}

impl<H: HeapHost> Default for Heap<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque typed storage for one heap record.
#[derive(Clone, Copy, Default)]
pub struct HeapSlot(Entry);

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
                    let Entry::Parameter(_, alias) = heap.slot_mut(offset(id.index())?)? else {
                        return Err(SnapshotError::Invalid);
                    };
                    *alias = Some(Alias {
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
            let Entry::Parameter(_, Some(node)) = heap.slot_mut(offset(id.index())?)? else {
                return Err(SnapshotError::Invalid);
            };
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
    serial: u64,
    active: u64,
}

impl<S> Work<S> {
    const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            used: 0,
            serial: 0,
            active: 0,
        }
    }

    fn frame<E>(&self) -> Result<Keys, Fault<E>> {
        Ok(Keys {
            start: self.used,
            next: self.used,
            serial: self.serial.checked_add(1).ok_or(Fault::Overflow)?,
            parent: self.active,
        })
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
        budget: &mut Budget,
        slots: Option<Storage<S>>,
        used: usize,
    ) -> Result<(), Fault<E>> {
        if let Some(slots) = slots {
            budget.release(Resource::MemoryBytes, byte_size(self.slots.capacity(), 0)?)?;
            self.slots = slots;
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
    pages: Storage<H::HeapSlots>,
    count: usize,
}

impl<H: HeapHost> InstancePath<'_, H> {
    /// `None` skips an already resolved method suffix or an uninterned
    /// prototype name. Only the method search can repeat in this borrow.
    pub async fn select(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        target: ObjectId,
        name: InstanceKey,
    ) -> Result<Option<(PropertyKey, Selection)>, Fault<H::Error>> {
        let key = match name {
            InstanceKey::Method => {
                PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::HasInstance)?)
            }
            InstanceKey::Prototype => {
                let Some(id) = self.heap.find(host, memory, &b"prototype".map(u16::from))? else {
                    return Ok(None);
                };
                PropertyKey::String(id)
            }
        };
        let bound = matches!(key, PropertyKey::Symbol(_))
            && matches!(self.heap.kind(target)?, ObjectKind::BoundFunction { .. });
        let mut id = target;
        for _ in 0..self.heap.slot_count()? {
            memory.charge_fuel(host, 1).await?;
            let object = self.heap.object(id)?;
            if matches!(object.kind, ObjectKind::Proxy { .. }) {
                return Ok(Some((key, Selection::Proxy(id))));
            }
            // Targets are distinct. Mark only their prototypes, which
            // cannot repeat within an acyclic ordinary chain.
            if bound && id != target && !pin!(self.visit(host, memory, id)).await? {
                return Ok(None);
            }
            if let (ObjectKind::ModuleNamespace { mut exports, .. }, PropertyKey::String(name)) =
                (object.kind, key)
            {
                while let Some(index) = exports {
                    memory.charge_fuel(host, 1).await?;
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
            let mut next = object.last;
            while let Some(index) = next {
                memory.charge_fuel(host, 1).await?;
                let p = Property::at(self.heap.slots()?, id, index)?;
                if p.key == key
                    && let Some(property) = p.descriptor
                {
                    return Ok(Some((key, Selection::Own(property))));
                }
                next = p
                    .links
                    .next(key, p.key, p.previous)
                    .map_err(|_| Fault::InvalidState)?;
            }
            let Some(parent) = object.prototype else {
                return Ok(Some((key, Selection::Absent)));
            };
            id = parent;
        }
        Err(Fault::InvalidState)
    }

    // Pages form a digital search tree over the high 24 bits of each ID.
    // Allocate only for the paths visited, not for an unrelated large heap.
    async fn visit(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        id: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        let group = id.index() >> 8;
        let mut at = 0;
        let mut bits = group;
        let slots = self.pages.write()?;
        while at < self.count {
            let Entry::Visits(seen) = &mut slots.get_mut(at).ok_or(Fault::Capacity)?.0 else {
                return Err(Fault::InvalidState);
            };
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
            group,
            bits: [0; 4],
            children: [None; 2],
        };
        page.mark(id)?;
        self.pages
            .write()?
            .get_mut(self.count)
            .ok_or(Fault::Capacity)?
            .0 = Entry::Visits(page);
        self.count = count;
        Ok(true)
    }
}

pub enum InstanceKey {
    Method,
    Prototype,
}

#[derive(Clone, Copy)]
struct Visits {
    group: u32,
    bits: [u64; 4],
    children: [Option<NonZeroU32>; 2],
}

impl Visits {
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
        let frame = heap.work.frame()?;
        budget.charge(host, Resource::Fuel, 1)?;
        heap.work.serial = frame.serial;
        heap.work.active = frame.serial;
        Ok(Self(frame))
    }

    /// The active key list belongs to the caller, which must release it
    /// on failure or transfer it on success.
    pub const fn keys(self) -> Keys {
        let mut keys = self.0;
        keys.rewind();
        keys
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
        self.0.check(heap)?;
        if heap.floor.is_some() || self.0.next != heap.work.used {
            return Err(Fault::InvalidState);
        }
        heap.check_value(key.value())?;
        let used = self.0.next.checked_add(1).ok_or(Fault::Overflow)?;
        let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let mut replacement = pin!(heap.work.grow(host, &mut guard, used)).await?;
        let dest = replacement.as_mut().unwrap_or(&mut heap.work.slots);
        let slot = dest.write()?.get_mut(self.0.next).ok_or(Fault::Capacity)?;
        guard.charge_fuel(host, 1).await?;
        slot.0 = Entry::Pending(key, None);
        heap.work.replace(&mut guard, replacement, used)?;
        self.0.next = used;
        guard.keep();
        Ok(())
    }
}

/// Frame-local ordered keys. Only the innermost live frame can be read
/// or released. The serial prevents access through an expired copy.
#[derive(Clone, Copy, Debug)]
pub struct Keys {
    start: usize,
    next: usize,
    serial: u64,
    parent: u64,
}

impl Keys {
    pub const fn check<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.serial != heap.work.active || self.next > heap.work.used {
            return Err(Fault::InvalidState);
        }
        Ok(())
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
        budget.charge(host, Resource::Fuel, 1)?;
        self.check(heap)?;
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
        budget.check(host)?;
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Some(key))
    }

    // The ordered scratch slots also form a digital search tree. The low
    // bit distinguishes strings and symbols; the rest are the interned ID.
    // A lookup needs at most one node per bit plus the final leaf.
    fn index_key<E>(
        slots: &mut [HeapSlot],
        key: PropertyKey,
        insert: Option<NonZeroUsize>,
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
            let (Entry::Indexed {
                key: candidate,
                children,
                ..
            }
            | Entry::JointItem(
                JointItem {
                    key: Some(candidate),
                    ..
                },
                children,
            )) = entry
            else {
                return Err(Fault::InvalidState);
            };
            if *candidate == key {
                if let Entry::Indexed { matched, .. } = entry {
                    *matched = true;
                }
                return Ok(true);
            }
            let link = children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            bits >>= 1;
            let Some(next) = *link else {
                *link = insert;
                return Ok(false);
            };
            at = next.get();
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
        self.check(heap)?;
        let len = heap
            .work
            .used
            .checked_sub(self.start)
            .ok_or(Fault::InvalidState)?;
        for at in 0..len {
            budget.charge_fuel(host, 1).await?;
            let rows = heap
                .work
                .slots
                .write()?
                .get_mut(self.start..heap.work.used)
                .ok_or(Fault::Capacity)?;
            let slot = rows.get_mut(at).ok_or(Fault::Capacity)?;
            let (Entry::Pending(key, None) | Entry::Indexed { key, .. }) = slot.0 else {
                return Err(Fault::InvalidState);
            };
            slot.0 = Entry::Indexed {
                key,
                children: [None; 2],
                matched: false,
            };
            if let Some(child) = NonZeroUsize::new(at)
                && Self::index_key(rows, key, Some(child))?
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
        self.check(heap)?;
        budget.charge(host, Resource::Fuel, 1)?;
        let rows = heap
            .work
            .slots
            .write()?
            .get_mut(self.start..heap.work.used)
            .ok_or(Fault::Capacity)?;
        Self::index_key(rows, key, None)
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
        self.check(heap)?;
        for at in self.start..heap.work.used {
            budget.charge_fuel(host, 1).await?;
            let slot = heap.work.slots.read()?.get(at).ok_or(Fault::Capacity)?;
            let Entry::Indexed { key, matched, .. } = slot.0 else {
                return Err(Fault::InvalidState);
            };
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
        self.check(heap)?;
        if self.next == self.start || heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let index = self.next.checked_sub(1).ok_or(Fault::InvalidState)?;
        let slot = heap
            .work
            .slots
            .write()?
            .get_mut(index)
            .ok_or(Fault::Capacity)?;
        let Entry::Pending(_, pending) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        if pending.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        *pending = Some(update);
        Ok(())
    }

    pub const fn rewind(&mut self) {
        self.next = self.start;
    }

    /// Skipped properties have no staged descriptor.
    pub fn staged<H>(&self, heap: &Heap<H>) -> Result<Option<Partial>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        if self.next == self.start {
            return Err(Fault::InvalidState);
        }
        let index = self.next.checked_sub(1).ok_or(Fault::InvalidState)?;
        let slot = heap.work.slots.read()?.get(index).ok_or(Fault::Capacity)?;
        let Entry::Pending(_, pending) = slot.0 else {
            return Err(Fault::InvalidState);
        };
        Ok(pending)
    }

    /// Also works after budget termination. The last release frees the
    /// complete buffer, including any former nested frame's spare capacity.
    pub fn release<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(heap)?;
        if heap.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        if self.start == 0 {
            budget.release(
                Resource::MemoryBytes,
                byte_size(heap.work.slots.capacity(), 0)?,
            )?;
            heap.work.slots = Storage::empty();
        }
        heap.work.used = self.start;
        heap.work.active = self.parent;
        Ok(())
    }
}

/// Integer-indexed objects cannot store array indices as ordinary
/// properties. Their other strings and symbols appear in creation order.
/// Walk the newest-first chain once and fill each disjoint range backwards.
pub struct ViewKeys {
    stored: StoredViewKeys,
    indices: Range<u32>,
    names: Range<u32>,
    symbols: Range<u32>,
}

impl ViewKeys {
    /// No guest code may run between sizing and filling the private array.
    pub async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<(u32, PropertyKey)>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(i) = self.indices.next() {
            budget.charge_fuel(host, 1).await?;
            let name = heap.intern_index(host, budget, i)?;
            return Ok(Some((i, PropertyKey::String(name))));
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
            if property.descriptor.is_some() {
                return Ok(Some(property.key));
            }
        }
        Ok(None)
    }
}

/// Cursor over own keys in ECMAScript order. The cursor contains no
/// borrowed data or hidden storage and only applies to its original heap.
#[derive(Clone, Copy)]
pub struct OwnKeys {
    id: ObjectId,
    exports: Option<u32>,
    head: Option<u32>,
    after: Option<Rank>,
    virtual_length: bool,
    unit: u32,
    units: u32,
}

impl OwnKeys {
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
            if property.descriptor.is_none() {
                return Ok(());
            }
        }
        *count = count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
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
        budget.charge_fuel(host, 1).await?;
        let mut best = None;
        if self.exports.is_none() && self.unit == self.units {
            let mut next = self.head;
            while let Some(index) = next {
                budget.charge_fuel(host, 1).await?;
                next = self.candidate(heap, index, None, &mut best)?;
            }
        }
        self.emit(host, budget, heap, best)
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
        budget.charge(host, Resource::Fuel, 1)?;
        let best = if self.exports.is_none() && self.unit == self.units {
            self.stored(host, budget, heap, None)?
        } else {
            None
        };
        self.emit(host, budget, heap, best)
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
    pub fn stored_index<H>(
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
            Ok(Some(index))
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
        if p.descriptor.is_none() {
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
            Some(IndexBound::From(start)) => matches!(rank, Rank::Index(n) if n >= start),
            Some(IndexBound::Before(end)) => matches!(rank, Rank::Index(n) if n < end),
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
    Index(u32),
    Length,
    Name(u32),
    Symbol(u32),
}

/// A view limited to published strings. Lone surrogates round-trip unchanged.
#[derive(Clone, Copy)]
pub struct Strings<'a> {
    slots: &'a [HeapSlot],
    units: &'a [u16],
    last: Option<StringId>,
    roots: StringRoots,
}

impl<'a> Strings<'a> {
    pub fn get(self, id: StringId) -> Option<&'a [u16]> {
        if id.index() >= jillclimb_string_unit::BASE {
            return jillclimb_string_unit::get(id);
        }
        let index = usize::try_from(id.index()).ok()?;
        let (Entry::String { start, end, .. } | Entry::Unindexed(PendingString { start, end, .. })) =
            self.slots.get(index)?.0
        else {
            return None;
        };
        self.units
            .get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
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
        let hit = if text.len() == 1 {
            work(1)?;
            let unit = text.next().ok_or(Fault::InvalidState)?;
            if text.next().is_some() {
                return Err(Fault::InvalidState);
            }
            Some(jillclimb_string_unit::id(unit))
        } else if self.last.is_some() && text.len() <= self.units.len() {
            Index::find_iter(&text, self.roots, |id| self.indexed(id), work)?
        } else {
            None
        };
        Ok(hit)
    }

    fn indexed(self, id: StringId) -> Option<(&'a Index, &'a [u16])> {
        let slot = self.slots.get(usize::try_from(id.index()).ok()?)?;
        let Entry::String { index, .. } = &slot.0 else {
            return None;
        };
        Some((index, self.get(id)?))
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
        let Some(HeapSlot(Entry::Root(Some(index)))) = self.slots.get(root) else {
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
        if object.realm != realm || !matches!(object.kind, ObjectKind::Ordinary) {
            return Err(Fault::InvalidState);
        }
        let mut next = object.last;
        while let Some(index) = next {
            if budget.used(Resource::Fuel) >= fallback {
                break;
            }
            budget
                .spend(signal, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let property = Property::at(self.slots, owner, index)?;
            if property.descriptor.is_some()
                && let PropertyKey::String(id) = property.key
                && matches(budget, self.get(id).ok_or(Fault::InvalidState)?).map_err(Stop::fault)?
            {
                return Ok(Some(id));
            }
            next = property.previous;
        }
        Ok(None)
    }

    fn prefix(self, id: StringId) -> Option<Prefix<'a>> {
        if self.last != Some(id) {
            return None;
        }
        let head = self.stored(id)?;
        if head.start.checked_add(head.units.len())? != self.units.len() {
            return None;
        }
        Some(head)
    }

    fn stored(self, id: StringId) -> Option<Prefix<'a>> {
        let slot = self.slots.get(usize::try_from(id.index()).ok()?)?;
        let Entry::String {
            start, end, index, ..
        } = &slot.0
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
pub struct UnitWriter<'a>(core::slice::IterMut<'a, u16>);

impl UnitWriter<'_> {
    pub fn remaining(&self) -> usize {
        self.0.len()
    }

    pub fn push(&mut self, unit: u16) -> Result<(), Fault<Infallible>> {
        *self.0.next().ok_or(Fault::Capacity)? = unit;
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

/// The write boundary also determines whether relocation preserves every
/// unpublished slot. Reserved transactions can hold scratch at the far end.
#[derive(Clone, Copy)]
enum Floor {
    Reserved(usize),
    Prefix(usize),
}

#[must_use]
pub struct Batch<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    cursor: Cursor,
    floor: Option<Floor>,
}

impl<'a, H: HeapHost> Batch<'a, H> {
    /// Initialize `[[HomeObject]]` once, before publishing the function.
    pub fn set_home(
        &mut self,
        function: ObjectId,
        object: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        if function == object
            || !matches!(
                self.kind(object)?,
                ObjectKind::Ordinary | ObjectKind::Function { .. }
            )
        {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::Function { home, .. } = &mut self.object_mut(function)?.kind else {
            return Err(Fault::InvalidState);
        };
        if home.is_some() {
            return Err(Fault::InvalidState);
        }
        *home = Some(object);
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
        self.intrinsic(Intrinsic::Global)?;
        if self
            .heap
            .cursor
            .last_global
            .is_some_and(|prior| prior >= scope)
        {
            return Err(Fault::InvalidState);
        }
        let index = self.heap.cursor.slots;
        let start = index.checked_add(1).ok_or(Fault::Overflow)?;
        let end = start
            .checked_add(Intrinsic::ALL.len())
            .ok_or(Fault::Overflow)?;
        let realm = RealmId::new(encode(start)?);
        let slots = self
            .heap
            .available_slots()?
            .get_mut(index..end)
            .ok_or(Fault::Capacity)?;
        budget.charge(host, Resource::Fuel, slots.len())?;
        let (header, roots) = slots.split_first_mut().ok_or(Fault::InvalidState)?;
        header.0 = Entry::Realm(scope);
        roots.fill(HeapSlot(Entry::Root(None)));
        self.heap.cursor.slots = end;
        self.heap.cursor.realm = realm;
        self.heap.cursor.last_global = Some(scope);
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
        budget.charge(host, Resource::Fuel, 1)?;
        if owner == 0 || self.heap.cursor.slots == 0 || self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        if let Some(value) = value {
            self.check_value(value)?;
        }
        let id = self
            .heap
            .push(host, budget, Entry::Export { owner, value })?;
        ExportId::new(id).ok_or(Fault::InvalidState)
    }

    /// Stage new global properties in the same transaction as their names.
    pub fn globals(self) -> Result<GlobalBatch<'a, H>, Fault<H::Error>> {
        let id = self.intrinsic(Intrinsic::Global)?;
        let global = self.object(id)?;
        if self.floor.is_some()
            || offset(id.index())? >= self.cursor.slots
            || !matches!(global.kind, ObjectKind::Ordinary)
        {
            return Err(Fault::InvalidState);
        }
        Ok(GlobalBatch {
            batch: self,
            id,
            global,
        })
    }

    /// Allocate a private record in the same batch as primitive boxing.
    pub fn start_for_in(
        &mut self,
        host: &H,
        budget: &mut Budget,
        object: Option<ObjectId>,
    ) -> Result<ForInId, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let state = ForIn::new(object);
        Ok(ForInId(self.heap.push(
            host,
            budget,
            Entry::ForIn(state, None, false),
        )?))
    }

    /// Append to an unpublished queue or prepend to a persistent visited
    /// list. The batch floor prevents mutation of already published keys.
    pub fn push_for_in_key(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ForInId,
        list: ForInList,
        name: StringId,
        previous: Option<ForInKeyId>,
    ) -> Result<ForInKeyId, Fault<H::Error>> {
        self.for_in(owner)?;
        self.string(name)?;
        if let Some(id) = previous {
            let key = self.for_in_key(owner, id, list)?;
            if list == ForInList::Pending && key.next.is_some() {
                return Err(Fault::InvalidState);
            }
        }
        let (key, tail) = ForInKey::insert(owner, list, name, previous);
        let id = ForInKeyId(self.heap.push(
            host,
            budget,
            Entry::ForInKey(key, Proof::default()),
        )?);
        if let Some(tail) = tail {
            let Entry::ForInKey(key, _) = self.heap.slot_mut(offset(tail.0)?)? else {
                return Err(Fault::InvalidState);
            };
            budget.check(host)?;
            key.next = Some(id);
        }
        Ok(id)
    }

    /// Publish the staged keys and cursor advance together.
    pub fn commit_for_in(
        self,
        host: &H,
        budget: &mut Budget,
        owner: ForInId,
        state: ForIn,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.floor = self.floor;
        let Entry::ForIn(current, ..) = self.heap.slot_mut(offset(owner.0)?)? else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        *current = state;
        self.commit();
        Ok(())
    }

    /// Publish together with a trusted internal-slot transition such as
    /// advancing the iterator that produced the newly allocated result.
    pub fn commit_kind(
        mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<(), Fault<H::Error>> {
        let publish = self.prepare_kind(host, budget, id, kind)?;
        publish();
        Ok(())
    }

    /// Finish all fallible checks for an internal-slot change. The
    /// caller can stage this change in a second store's transaction and
    /// publish it infallibly once that transaction commits. Dropping the
    /// returned closure leaves both the slot and rollback point untouched.
    /// The second store must check cancellation at its commit point.
    /// Invoke the closure immediately afterward without another suspension.
    pub fn prepare_kind<'slot>(
        &'slot mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<impl FnOnce() + use<'slot, H>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let index = offset(id.index())?;
        self.heap.writable_from(index, self.floor)?;
        let slots = self.heap.slots.write()?;
        let slot = slots.get_mut(index).ok_or(Fault::Capacity)?;
        let Entry::Object(object) = &mut slot.0 else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        let end = self.heap.cursor;
        let rollback = &mut self.cursor;
        let floor = &mut self.heap.floor;
        Ok(move || {
            object.kind = kind;
            *rollback = end;
            *floor = Some(Floor::Reserved(end.slots));
        })
    }

    /// Publish the batch and an atomic transition of related state.
    /// See [`Heap::transition`] for the callback's obligations.
    pub fn commit_transition(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        update: impl FnOnce(&mut Budget) -> Result<ObjectKind, Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.floor = self.floor;
        self.heap.transition(host, budget, id, update)?;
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
        let (index, descriptor) = self.data_write(host, budget, id, key, value)?;
        self.heap.floor = self.floor;
        self.heap
            .update_property(host, budget, id, index, descriptor)?;
        self.commit();
        Ok(())
    }

    /// Publish an ordinary data write and a trusted internal-slot transition
    /// together. For example, finishing a `RegExp` iterator can also reset
    /// its matcher's index. Mapped parameters need a third write.
    pub fn commit_set_kind(
        self,
        host: &H,
        budget: &mut Budget,
        write: (ObjectId, PropertyKey, Value),
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let (owner, key, value) = write;
        let (index, descriptor) = self.data_write(host, budget, owner, key, value)?;
        let target = offset(id.index())?;
        let index = offset(index)?;
        self.heap.floor = self.floor;
        self.heap.writable(offset(owner.index())?)?;
        self.heap.writable(index)?;
        self.heap.writable(target)?;
        if target == index {
            return Err(Fault::InvalidState);
        }
        let slots = self.heap.slots.write()?;
        let [prop, obj] = slots
            .get_disjoint_mut([index, target])
            .map_err(|_| Fault::Capacity)?;
        let (Entry::Property(property), Entry::Object(object)) = (&mut prop.0, &mut obj.0) else {
            return Err(Fault::InvalidState);
        };
        if property.owner != owner || property.key != key || property.parameter.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        property.descriptor = Some(descriptor);
        object.kind = kind;
        self.commit();
        Ok(())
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
        if history.is_none() && write.is_none() && done.is_none() {
            budget.check(host)?;
            self.commit();
            return Ok(());
        }
        let mut fields = 0..0;
        if let Some(history) = history {
            budget.charge(host, Resource::Fuel, 11)?;
            if !history.valid(|id| self.heap.string(id).map(<[u16]>::len))? {
                return Err(Fault::InvalidState);
            }
            let id = self.heap.intrinsic(Intrinsic::RegExp)?;
            let index = offset(id.index())?;
            self.heap.writable_from(index, self.floor)?;
            let start = index.checked_add(1).ok_or(Fault::Overflow)?;
            fields = start..start.checked_add(2).ok_or(Fault::Overflow)?;
        }
        let mut property = 0..0;
        let data = if let Some((id, key, value)) = write {
            let (index, descriptor) = self.data_write(host, budget, id, key, value)?;
            self.heap.writable_from(offset(id.index())?, self.floor)?;
            let index = offset(index)?;
            self.heap.writable_from(index, self.floor)?;
            property = index..index.checked_add(1).ok_or(Fault::Overflow)?;
            Some((id, key, descriptor))
        } else {
            None
        };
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
        let [fields, property, iterator] = slots
            .get_disjoint_mut([fields, property, iterator])
            .map_err(|_| Fault::InvalidState)?;
        let fields = if let Some(history) = history {
            let [
                HeapSlot(Entry::RegExpHead(head)),
                HeapSlot(Entry::RegExpTail(tail)),
            ] = fields
            else {
                return Err(Fault::InvalidState);
            };
            Some((head, tail, history))
        } else {
            None
        };
        let property = if let Some((id, key, descriptor)) = data {
            let [HeapSlot(Entry::Property(slot))] = property else {
                return Err(Fault::InvalidState);
            };
            if slot.owner != id || slot.key != key || slot.parameter.is_some() {
                return Err(Fault::InvalidState);
            }
            Some((slot, descriptor))
        } else {
            None
        };
        let done = if done.is_some() {
            let [
                HeapSlot(Entry::Object(Object {
                    kind: ObjectKind::RegExpStringIterator { done, .. },
                    ..
                })),
            ] = iterator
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
        if let Some((slot, descriptor)) = property {
            slot.descriptor = Some(descriptor);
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
    ) -> Result<(u32, Descriptor), Fault<H::Error>> {
        let object = self.heap.object(id)?;
        let Some(Located {
            index: Some(index),
            mut descriptor,
        }) = self.heap.locate(host, budget, id, object, key)?
        else {
            return Err(Fault::InvalidState);
        };
        let Kind::Data {
            value: current,
            writable: true,
        } = &mut descriptor.kind
        else {
            return Err(Fault::InvalidState);
        };
        self.heap.check_value(value)?;
        *current = value;
        Ok((index, descriptor))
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
        element: PrivateElement,
        is_static: bool,
    ) -> Result<bool, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let method = element.function().ok_or(Fault::InvalidState)?;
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
            Member::Own(element)
        } else {
            Member::Definition(element)
        };
        let mut next = self.heap.object(class)?.private;
        while let Some(index) = next {
            let link = self.heap.class_member(host, budget, class, index)?;
            next = link.previous;
            if link.name != name {
                continue;
            }
            budget.check(host)?;
            let Some(pair) = link.member.pair(member) else {
                return Ok(false);
            };
            self.heap.floor = self.floor;
            let Entry::Private(link, _) = self.heap.slot_mut(offset(index.get())?)? else {
                return Err(Fault::InvalidState);
            };
            budget.check(host)?;
            link.member = pair;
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
    pub async fn commit_template(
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
        if object.extensible {
            return Err(Fault::InvalidState);
        }
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge_fuel(host, 1).await?;
            if !self.heap.check_integrity(value, index, true, &mut next)? {
                return Err(Fault::InvalidState);
            }
        }
        let entry = Entry::Template {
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

/// Global property additions share a private chain head until commit.
/// Declarations must first check lexical conflicts outside this heap.
#[must_use]
pub struct GlobalBatch<'a, H: HeapHost> {
    batch: Batch<'a, H>,
    id: ObjectId,
    global: Object,
}

impl<H: HeapHost> GlobalBatch<'_, H> {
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
        let key = PropertyKey::String(name);
        let descriptor = Descriptor {
            configurable,
            ..Descriptor::data(Value::Undefined)
        };
        let mut property = Property {
            owner: self.id,
            key,
            descriptor: Some(descriptor),
            parameter: None,
            previous: self.global.last,
            links: Links::EMPTY,
        };
        if let Some(current) = self.locate(host, budget, self.id, self.global, key)? {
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
            property.previous = Some(current.index.ok_or(Fault::InvalidState)?);
            let used = self.cursor.slots;
            let count = self
                .cursor
                .replacements
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let slot = self
                .available_slots()?
                .get_mut(used..)
                .and_then(|spare| spare.last_mut())
                .ok_or(Fault::Capacity)?;
            budget.check(host)?;
            slot.0 = Entry::Property(property);
            self.cursor.replacements = count;
            return Ok(true);
        }
        if !self.global.extensible {
            return Ok(false);
        }
        property.links = Property::links(self.slots()?, self.id, self.global.last, key, || {
            budget.charge(host, Resource::Fuel, 1)
        })?;
        self.global.last = Some(self.batch.push(host, budget, Entry::Property(property))?);
        Ok(true)
    }

    pub fn commit(self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        let heap = &mut *self.batch.heap;
        let slots = heap.slots.write()?;
        let end = slots
            .len()
            .checked_sub(heap.cursor.replacements)
            .ok_or(Fault::Capacity)?;
        let (slots, updates) = slots.split_at_mut_checked(end).ok_or(Fault::Capacity)?;
        let slots = slots.get_mut(..heap.cursor.slots).ok_or(Fault::Capacity)?;
        let index = offset(self.id.index())?;
        if !matches!(slots.get(index), Some(HeapSlot(Entry::Object(_)))) {
            return Err(Fault::InvalidState);
        }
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
    /// Forward hints never confer visibility. A rolled-back split has
    /// no corresponding back edge in the published heap.
    fn link_string<E>(slots: &mut [Self], child: &Index, id: StringId) -> Result<(), Fault<E>> {
        if let Some(parent) = child.parent() {
            let slot = slots
                .get_mut(offset(parent.index())?)
                .ok_or(Fault::Capacity)?;
            let Entry::String { index, .. } = &mut slot.0 else {
                return Err(Fault::InvalidState);
            };
            index.link(child, id)?;
        }
        Ok(())
    }

    fn global_change<'a, E>(
        &self,
        slots: &'a mut [Self],
        id: ObjectId,
    ) -> Result<(&'a mut Descriptor, Descriptor), Fault<E>> {
        let Entry::Property(update) = self.0 else {
            return Err(Fault::InvalidState);
        };
        let index = offset(update.previous.ok_or(Fault::InvalidState)?)?;
        let Some(Self(Entry::Property(property))) = slots.get_mut(index) else {
            return Err(Fault::InvalidState);
        };
        if property.owner != id || update.owner != id || property.key != update.key {
            return Err(Fault::InvalidState);
        }
        Ok((
            property.descriptor.as_mut().ok_or(Fault::InvalidState)?,
            update.descriptor.ok_or(Fault::InvalidState)?,
        ))
    }
}

impl<H: HeapHost> Deref for GlobalBatch<'_, H> {
    type Target = Heap<H>;
    fn deref(&self) -> &Self::Target {
        &self.batch
    }
}

impl<H: HeapHost> DerefMut for GlobalBatch<'_, H> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.batch
    }
}

#[derive(Clone, Copy)]
struct Cursor {
    realm: RealmId,
    last_global: Option<NonZeroU32>,
    primary_shadow: Option<NonZeroU32>,
    slots: usize,
    replacements: usize,
    parameters: u32,
    units: usize,
    last_string: Option<StringId>,
    roots: StringRoots,
    last_template: Option<u32>,
    last_field: Option<u32>,
}

/// Handle to a private, immutable argument list in one heap.
#[derive(Clone, Copy, Debug)]
pub struct ArgumentList(u32);

impl ArgumentList {
    pub const fn index(self) -> u32 {
        self.0
    }

    pub const fn token(self) -> Value {
        Value::Object(ObjectId::new(self.0))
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
    start: u32,
    end: u32,
    next: u32,
    hash: Digest,
}

impl PendingString {
    const fn new(start: u32, end: u32) -> Self {
        Self {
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

// Restore finishes checking syntax before the collector sorts string spans.
// Share one word to preserve the heap slot size charged by older writers.
#[derive(Clone, Copy, Default)]
struct Validation {
    scratch: u32,
}

impl Validation {
    const PATTERN_MODES: usize = 3;
    const RAW_JSON: u32 = 1 << 24;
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
        if object.realm != RealmId::PRIMARY || object.extensible || object.prototype.is_some() {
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
                let (Entry::ForInKey(_, node)
                | Entry::NamespaceOwner { proof: node, .. }
                | Entry::Template { proof: node, .. }
                | Entry::RegisteredSymbol(_, node)) = entry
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

#[derive(Clone, Copy, Default)]
enum Entry {
    #[default]
    Empty,
    // Only permitted in temporary storage, never in the serialized heap.
    NamespaceOwner {
        proof: Proof,
        exports: Option<u32>,
        last: Option<u32>,
        private: Option<NonZeroU32>,
    },
    Visits(Visits),
    Pending(PropertyKey, Option<Partial>),
    Ranked((Rank, PropertyKey)),
    Indexed {
        key: PropertyKey,
        children: [Option<NonZeroUsize>; 2],
        matched: bool,
    },
    Root(Option<u32>),
    // LegacyArguments, Reflect.apply, BigInt.asIntN and Math.max.
    CompactRoots([Option<u32>; 4]),
    Realm(NonZeroU32),
    BoundReceiver {
        receiver: Value,
        base: ObjectId,
    },
    BoundArgument(Value),
    JointItem(JointItem, [Option<NonZeroUsize>; 2]),
    Argument {
        claimed: bool,
        count: u32,
        item: Option<(ArgumentList, Value)>,
    },
    RegExpHead(jillclimb_regexp_record::Head),
    RegExpTail(jillclimb_regexp_record::Tail),
    DurationTail([f64; 7]),
    FinalizationCell {
        owner: ObjectId,
        previous: Option<u32>,
        cell: Cell,
    },
    Unindexed(PendingString),
    String {
        start: u32,
        end: u32,
        index: Index,
        validated: Validation,
    },
    Symbol(Option<StringId>),
    RegisteredSymbol(StringId, Proof),
    Resource {
        root: ObjectId,
        previous: Option<ResourceId>,
        action: Action,
    },
    Template {
        site: TemplateSite,
        value: ObjectId,
        previous: Option<u32>,
        proof: Proof,
    },
    Object(Object),
    Property(Property),
    Namespace(jillclimb_namespace::Export),
    Parameter(Parameter, Option<Alias>),
    ClassField(FieldLink),
    Private(Link, PrivateProof),
    Export {
        owner: u32,
        value: Option<Value>,
    },
    ForIn(ForIn, Option<ForInKeyId>, bool),
    ForInKey(ForInKey, Proof),
}

impl Entry {
    fn trace(&mut self, id: u32, gc: &mut Gc<'_>) -> GcResult {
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
            Self::Root(link) => trace_slot(gc, link)?,
            Self::CompactRoots(links) => {
                for link in links {
                    trace_slot(gc, link)?;
                }
            }
            Self::Realm(scope) => trace_nonzero(gc, Space::Environment, scope)?,
            Self::BoundArgument(value) => *value = gc.value(*value)?,
            Self::BoundReceiver { receiver, base } => {
                *receiver = gc.value(*receiver)?;
                *base = gc.object(*base)?;
            }
            Self::JointItem(item, _) => {
                item.object = gc.object(item.object)?;
                trace_object(gc, &mut item.method)?;
                if let Some(key) = &mut item.key {
                    *key = gc.key(*key)?;
                }
                item.padding = gc.value(item.padding)?;
            }
            Self::Argument { item, .. } => {
                if let Some((list, value)) = item {
                    list.0 = gc.index(Space::Heap, list.0)?;
                    *value = gc.value(*value)?;
                }
            }
            Self::RegExpHead(head) => head.gc(gc)?,
            Self::RegExpTail(_)
            | Self::DurationTail(_)
            | Self::String { .. }
            | Self::Symbol(None) => {}
            Self::FinalizationCell {
                owner,
                previous,
                cell,
            } => {
                *owner = gc.object(*owner)?;
                trace_slot(gc, previous)?;
                match cell {
                    Cell::Registered {
                        target,
                        held,
                        token,
                    } => {
                        target.gc(gc)?;
                        *held = gc.value(*held)?;
                        if let Some(token) = token {
                            token.gc(gc)?;
                        }
                    }
                    Cell::Removed(token) => token.gc(gc)?,
                }
            }
            Self::Symbol(Some(name)) | Self::RegisteredSymbol(name, _) => {
                *name = gc.string(*name)?
            }
            Self::Resource {
                root,
                previous,
                action,
            } => {
                *root = gc.object(*root)?;
                if let Some(id) = previous {
                    id.gc(gc)?;
                }
                match action {
                    Action::Use {
                        method, receiver, ..
                    } => {
                        *method = gc.object(*method)?;
                        *receiver = gc.object(*receiver)?;
                    }
                    Action::Adopt {
                        realm,
                        method,
                        value,
                    } => {
                        if *realm != RealmId::PRIMARY {
                            *realm = RealmId::new(gc.index(Space::Heap, realm.index())?);
                        }
                        *method = gc.object(*method)?;
                        *value = gc.value(*value)?;
                    }
                    Action::Defer(method) => *method = gc.object(*method)?,
                    Action::Empty => {}
                }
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
                object.kind.gc(gc)?;
                if object.realm != RealmId::PRIMARY {
                    object.realm = RealmId::new(gc.index(Space::Heap, object.realm.index())?);
                }
                // Only restore uses this cache to link jobs. Tracing it
                // would charge a different number of edges after restore.
                object.restore_link = object.realm.index();
                trace_object(gc, &mut object.prototype)?;
                if let Some(link) = &mut object.private {
                    trace_nonzero(gc, Space::Heap, link)?;
                }
            }
            Self::Property(p) => {
                p.owner = gc.object(p.owner)?;
                p.key = gc.key(p.key)?;
                if let Some(param) = &mut p.parameter {
                    *param = ParameterId::new(gc.index(Space::Heap, param.index())?)
                        .ok_or(Fault::InvalidState)?;
                }
                if let Some(desc) = &mut p.descriptor {
                    match &mut desc.kind {
                        Kind::Data { value, .. } => *value = gc.value(*value)?,
                        Kind::Accessor { get, set } => {
                            trace_object(gc, get)?;
                            trace_object(gc, set)?;
                        }
                    }
                }
            }
            Self::Namespace(row) => {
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
            Self::Parameter(param, _) => {
                param.property = gc.index(Space::Heap, param.property)?;
                param.scope = gc.index(Space::Environment, param.scope)?;
                param.value = gc.value(param.value)?;
            }
            Self::ClassField(link) => {
                link.field.class = gc.object(link.field.class)?;
                link.field.key = gc.key(link.field.key)?;
                link.field.initializer = gc.object(link.field.initializer)?;
            }
            Self::Private(link, _) => {
                link.owner = gc.object(link.owner)?;
                link.name = PrivateId::new(gc.index(Space::Environment, link.name.index())?)
                    .ok_or(Fault::InvalidState)?;
                if let Some(prev) = &mut link.previous {
                    trace_nonzero(gc, Space::Heap, prev)?;
                }
                match &mut link.member {
                    Member::Instance(definition) => trace_nonzero(gc, Space::Heap, definition)?,
                    Member::Own(element) | Member::Definition(element) => match element {
                        PrivateElement::Field(value) => *value = gc.value(*value)?,
                        PrivateElement::Method(method) => *method = gc.object(*method)?,
                        PrivateElement::Accessor { get, set } => {
                            trace_object(gc, get)?;
                            trace_object(gc, set)?;
                        }
                    },
                }
            }
            Self::Export { owner, value } => {
                *owner = gc.index(Space::Environment, *owner)?;
                if let Some(value) = value {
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
            Self::ForInKey(key, _) => {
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
    prototype: Option<ObjectId>,
    state: ObjectState,
    // Segment iterator links during validation, then the job callback realm.
    restore_link: u32,
    extensible: bool,
    last: Option<u32>,
    private: Option<NonZeroU32>,
}

impl Object {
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

// Prototype validation finishes before job linking needs this scratch.
#[derive(Clone, Copy)]
enum ObjectState {
    Unchecked,
    Visiting,
    Checked,
    Revoked,
}

#[derive(Clone, Copy)]
struct Property {
    owner: ObjectId,
    key: PropertyKey,
    descriptor: Option<Descriptor>,
    parameter: Option<ParameterId>,
    previous: Option<u32>,
    links: Links,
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

#[derive(Clone, Copy)]
enum Name<'a> {
    Existing(PropertyKey),
    Unstored(&'a [u16]),
}

impl Name<'_> {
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
        budget.check(host)?;
        let units = match self {
            Self::Existing(PropertyKey::String(key)) => Some(heap.string(key)?),
            Self::Existing(PropertyKey::Symbol(key)) => {
                heap.symbol(key)?;
                None
            }
            Self::Unstored(text) => Some(text),
        };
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
            if matches!(object.kind, ObjectKind::TypedArray { .. })
                && let Some(units) = units
            {
                budget.charge(host, Resource::Fuel, 1)?;
                if let Some(index) = jillclimb_typed_index::classify(units)? {
                    budget.check(host)?;
                    return Ok(Selection::Indexed(id, index));
                }
            }
            if matches!(object.kind, ObjectKind::ModuleNamespace { .. }) {
                let property = match self {
                    Self::Existing(key) => heap.read_own(host, budget, id, key)?,
                    Self::Unstored(_) => {
                        budget.charge(host, Resource::Fuel, 1)?;
                        PropertyRead::Absent
                    }
                };
                budget.check(host)?;
                return Ok(Selection::Namespace(property));
            }
            let own = match self {
                Self::Existing(key) => heap
                    .locate(host, budget, id, object, key)?
                    .map(|p| p.descriptor),
                Self::Unstored(text) => {
                    budget.charge(host, Resource::Fuel, 1)?;
                    heap.virtual_property(object.kind, text)?
                }
            };
            budget.check(host)?;
            if let Some(descriptor) = own {
                return Ok(Selection::Own(descriptor));
            }
            let Some(parent) = object.prototype else {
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
    slots: Storage<H::HeapSlots>,
    units: Storage<H::StringUnits>,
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
        let ObjectKind::ModuleNamespace { mut exports, .. } = self.kind(id)? else {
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
        if object.extensible
            || frozen && matches!(object.kind, ObjectKind::Array { writable: true, .. })
        {
            return Ok(false);
        }
        let mut next = object.last;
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
        if let Some(d) = property.descriptor
            && (d.configurable || frozen && matches!(d.kind, Kind::Data { writable: true, .. }))
        {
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
        let Entry::Object(mut object) = slots.get(start).ok_or(Fault::InvalidState)?.0 else {
            return Err(Fault::InvalidState);
        };
        object.check_ordinary_elements()?;
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 2)?;
            let Entry::Property(mut property) =
                slots.get(offset(index)?).ok_or(Fault::InvalidState)?.0
            else {
                return Err(Fault::InvalidState);
            };
            property.materialize(slots)?;
            next = property.previous_for(id, index)?;
        }
        budget.check(host)?;
        // Commit in the same storage view. No list links or slot kinds change
        // during this pass, and no host calls occur after the first write.
        let frozen = level == Integrity::Frozen;
        let mut next = object.last;
        while let Some(index) = next {
            let pos = offset(index)?;
            let Entry::Property(mut property) = slots.get(pos).ok_or(Fault::InvalidState)?.0 else {
                return Err(Fault::InvalidState);
            };
            if frozen {
                property.materialize(slots)?;
                property.parameter = None;
            }
            if let Some(descriptor) = &mut property.descriptor {
                descriptor.configurable = false;
                if frozen && let Kind::Data { writable, .. } = &mut descriptor.kind {
                    *writable = false;
                }
            }
            next = property.previous;
            slots.get_mut(pos).ok_or(Fault::InvalidState)?.0 = Entry::Property(property);
        }
        object.extensible = false;
        if frozen && let ObjectKind::Array { writable, .. } = &mut object.kind {
            *writable = false;
        }
        slots.get_mut(start).ok_or(Fault::InvalidState)?.0 = Entry::Object(object);
        Ok(())
    }
}

impl Property {
    /// Array indices enumerate numerically. After a shrink, reuse the
    /// newest deleted entry for the exact key, preserving its links. Other
    /// keys must retain their insertion order. On a miss, leave this new
    /// property ready to append.
    fn grow_index(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        slots: &mut [HeapSlot],
        units: &[u16],
        length: u32,
        grown: u32,
    ) -> Result<bool, Fault<Infallible>> {
        let mut visit = || budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault);
        self.links = Self::links(slots, self.owner, self.previous, self.key, &mut visit)?;
        // The longest prefix skips only other keys. Follow collisions and
        // saturated links in the same checked view used to build the index.
        let first = match self.links.next(self.key, self.key, self.previous) {
            Ok(first) => first,
            Err(InvalidLink) => return Err(Fault::InvalidState),
        };
        let Some((index, found)) = Self::find(slots, self.owner, first, self.key, |_| true, visit)?
        else {
            return Ok(false);
        };
        let expected = grown.checked_sub(1).ok_or(Fault::InvalidState)?;
        if found.array_index(slots, units)? != Some(expected) {
            return Err(Fault::InvalidState);
        }
        let [owner, element] = slots
            .get_disjoint_mut([offset(self.owner.index())?, offset(index)?])
            .map_err(|_| Fault::InvalidState)?;
        let (Entry::Object(array), Entry::Property(entry)) = (&mut owner.0, &mut element.0) else {
            return Err(Fault::InvalidState);
        };
        if array.last != self.previous
            || !array.extensible
            || !matches!(array.kind, ObjectKind::Array { length: old, writable: true } if old == length)
            || entry.descriptor.is_some()
            || entry.parameter.is_some()
        {
            return Err(Fault::InvalidState);
        }
        // find checks that the property follows its writable owner. Neither
        // update can cross the batch floor. No host access follows the poll.
        budget.poll(host).map_err(Stop::fault)?;
        entry.descriptor = self.descriptor;
        array.kind = ObjectKind::Array {
            length: grown,
            writable: true,
        };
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
            step = match builder.visit(p.key, p.previous, p.links) {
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
        Self::find(slots, owner, next, key, |p| p.descriptor.is_some(), work)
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
            next = match p.links.next(key, p.key, p.previous) {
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

    /// Linked data properties read their live environment value.
    fn materialize<E>(&mut self, slots: &[HeapSlot]) -> Result<(), Fault<E>> {
        if let Some(id) = self.parameter {
            let Some(Descriptor {
                kind:
                    Kind::Data {
                        value,
                        writable: true,
                    },
                ..
            }) = &mut self.descriptor
            else {
                return Err(Fault::InvalidState);
            };
            *value = parameter(slots, id)?;
        }
        Ok(())
    }

    fn array_index<E>(&self, slots: &[HeapSlot], units: &[u16]) -> Result<Option<u32>, Fault<E>> {
        let PropertyKey::String(id) = self.key else {
            return Ok(None);
        };
        let strings = Strings {
            slots,
            units,
            last: None,
            roots: StringRoots::EMPTY,
        };
        Ok(array_index(strings.get(id).ok_or(Fault::InvalidState)?))
    }

    /// All records follow their owner in storage and point strictly backward.
    fn previous_for<E>(&self, owner: ObjectId, index: u32) -> Result<Option<u32>, Fault<E>> {
        if self.owner != owner
            || index <= owner.index()
            || self.previous.is_some_and(|p| p >= index)
        {
            return Err(Fault::InvalidState);
        }
        Ok(self.previous)
    }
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
    gc: &mut Gc<'_>,
) -> GcResult {
    let mut next = sorted_spans(slots, || gc.check())?;
    let mut read = 0u32;
    let mut written = 0u32;
    while next != u32::MAX {
        gc.check()?;
        let Entry::String {
            start,
            end,
            validated,
            ..
        } = &mut slots.get_mut(offset(next)?).ok_or(Fault::Capacity)?.0
        else {
            return Err(Fault::InvalidState);
        };
        next = core::mem::take(&mut validated.scratch);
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
            last: cursor.last_string,
            roots: cursor.roots,
        };
        let id = StringId::new(encode(i)?);
        *index = index.relocate(
            text,
            cursor.roots,
            |id| strings.indexed(id),
            growth,
            || gc.check(),
        )?;
        cursor.roots.insert(id, index, growth, text.len());
        HeapSlot::link_string(prefix, index, id)?;
        cursor.last_string = Some(id);
    }
    Ok(())
}

/// Ordinary strings and prefix extensions already follow physical order.
/// For overlapping views, sort by start using only the slots' own links.
fn sorted_spans(slots: &mut [HeapSlot], mut check: impl FnMut() -> GcResult) -> GcResult<u32> {
    let mut head = u32::MAX;
    let mut start_after = u32::MAX;
    let mut ordered = true;
    for (i, slot) in slots.iter_mut().enumerate().rev() {
        check()?;
        if let Entry::String {
            start, validated, ..
        } = &mut slot.0
        {
            validated.scratch = head;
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
        |slot| {
            let Entry::String { validated, .. } = &mut slot.0 else {
                return None;
            };
            Some(&mut validated.scratch)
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

fn parameter<E>(slots: &[HeapSlot], id: ParameterId) -> Result<Value, Fault<E>> {
    let Some(HeapSlot(Entry::Parameter(cell, _))) = slots.get(offset(id.index())?) else {
        return Err(Fault::InvalidState);
    };
    Ok(cell.value)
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
    Name::Existing(key).select(host, budget, heap, target)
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
    let name = if let Some(id) = heap.find(host, budget, units)? {
        Name::Existing(PropertyKey::String(id))
    } else {
        Name::Unstored(units)
    };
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
    for &value in excluded {
        budget.charge_fuel(host, 1).await?;
        if !matches!(value, Value::String(_) | Value::Symbol(_)) {
            return Err(Fault::InvalidState);
        }
        heap.check_value(value)?;
    }
    let count = pin!(heap.own_key_count_funded(host, budget, source)).await?;
    let mut cursor = heap.own_keys(host, budget, source)?;
    let virtual_keys = offset(cursor.units)?
        .checked_add(usize::from(cursor.virtual_length))
        .ok_or(Fault::Overflow)?;
    let units = virtual_keys.checked_mul(10).ok_or(Fault::Overflow)?;
    let start = heap.work.used;
    let required = start.checked_add(count).ok_or(Fault::Overflow)?;
    let frame = heap.work.frame()?;
    let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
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
        used = used.checked_add(1).ok_or(Fault::Overflow)?;
        slot.0 = if let Some(rank) = rank {
            Entry::Ranked((rank, key))
        } else {
            ordered_end = used;
            Entry::Pending(key, None)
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
            Some(row)
        },
        |a, b| a.0.cmp(&b.0)
    ))
    .await?;
    for slot in rows {
        guard.charge_fuel(host, 1).await?;
        let Entry::Ranked((_, key)) = slot.0 else {
            return Err(Fault::InvalidState);
        };
        slot.0 = Entry::Pending(key, None);
    }
    guard.check(host)?;
    batch.work.replace(&mut guard, replacement, used)?;
    batch.work.serial = frame.serial;
    batch.work.active = frame.serial;
    batch.commit();
    guard.keep();
    Ok(frame)
}

/// Integer handles in serialized values belong to the realm's separate store.
fn check_bigint<E>(value: Value, external: &impl Fn(ObjectKind) -> Result<(), E>) -> Result<(), E> {
    if let Value::BigInt(id) = value {
        external(ObjectKind::BigInt(id))?;
    }
    Ok(())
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

fn offset<E>(index: u32) -> Result<usize, Fault<E>> {
    usize::try_from(index).map_err(|_| Fault::Overflow)
}

fn encode<E>(index: usize) -> Result<u32, Fault<E>> {
    u32::try_from(index).map_err(|_| Fault::Overflow)
}

fn root_index<E>(realm: RealmId, name: Intrinsic) -> Result<usize, Fault<E>> {
    offset(realm.index())?
        .checked_add(name.index())
        .ok_or(Fault::Overflow)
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
