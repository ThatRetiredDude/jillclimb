//! Instance-local storage. Handles address flat slots, so cycles never
//! require native recursion, even during destruction.
#![forbid(unsafe_code)]
#![no_std]

use core::ops::{Deref, DerefMut};

use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Host, Limit, Reservation, Resource};
use property::{Descriptor, Kind, Partial, array_index};
use value::{ObjectId, PropertyKey, StringId, SymbolId, Value};

pub use object_kind::{ArrayIteration, ObjectKind};

const LENGTH: &[u16] = &[108, 101, 110, 103, 116, 104];

/// Both views must expose the same stable, initialized storage. Only the
/// caller's requested number of slots may be exposed.
pub trait HeapHost: Host {
    type HeapSlots: AsRef<[HeapSlot]> + AsMut<[HeapSlot]>;
    type StringUnits: AsRef<[u16]> + AsMut<[u16]>;

    fn heap_slots(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::HeapSlots, Self::Error>>;
    fn string_units(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::StringUnits, Self::Error>>;
}

pub struct Heap<H: HeapHost> {
    slots: Option<H::HeapSlots>,
    units: Option<H::StringUnits>,
    cursor: Cursor,
    floor: Option<usize>,
}

impl<H: HeapHost> Heap<H> {
    pub const fn new() -> Self {
        Self {
            slots: None,
            units: None,
            cursor: Cursor {
                slots: 0,
                units: 0,
                last_string: None,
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
        budget.check(host)?;
        let mut slots = Growth::new(
            self.slots.as_ref().map_or(0, |s| s.as_ref().len()),
            self.cursor.slots,
            slots,
            string_unit::BASE,
        )?;
        let mut units = Growth::new(
            self.units.as_ref().map_or(0, |s| s.as_ref().len()),
            self.cursor.units,
            units,
            u32::MAX,
        )?;
        if slots.next == 0 && units.next == 0 {
            return Ok(());
        }
        if self.floor.is_some() {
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
            }
        }
        let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let replacement = self
            .replacement(host, &mut guard, slots.next, units.next)
            .await?;
        guard.release(Resource::MemoryBytes, old_bytes)?;
        if let Some(slots) = replacement.slots {
            self.slots = Some(slots);
        }
        if let Some(units) = replacement.units {
            self.units = Some(units);
        }
        guard.keep();
        Ok(())
    }

    /// Copy a trusted, pristine intrinsic graph into fresh host storage.
    /// Expose this only on a sealed template. The template owner must also
    /// account for the original bootstrap work using the receiving policy.
    pub async fn duplicate(&self, host: &H, budget: &mut Budget) -> Result<Self, Fault<H::Error>> {
        if self.floor.is_some() {
            return Err(Fault::InvalidState);
        }
        let slots = self.slots.as_ref().map_or(0, |s| s.as_ref().len());
        let units = self.units.as_ref().map_or(0, |s| s.as_ref().len());
        if self.cursor.slots > slots || self.cursor.units > units {
            return Err(Fault::Capacity);
        }
        let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let fresh = self.replacement(host, &mut guard, slots, units).await?;
        guard.keep();
        Ok(Self {
            slots: fresh.slots,
            units: fresh.units,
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
        let slots = if slots == 0 {
            None
        } else {
            let mut fresh = guard
                .extend_storage(host, slots, || host.heap_slots(slots))
                .await?;
            copy(host, guard, self.slots()?, fresh.as_mut())?;
            Some(fresh)
        };
        let units = if units == 0 {
            None
        } else {
            let mut fresh = guard
                .extend_storage(host, units, || host.string_units(units))
                .await?;
            copy(host, guard, self.units()?, fresh.as_mut())?;
            Some(fresh)
        };
        guard.check(host)?;
        Ok(Replacement { slots, units })
    }

    /// Start a transaction on unpublished slots in pre-reserved capacity.
    /// Only new objects can be mutated until commit or rollback.
    pub const fn batch(&mut self) -> Batch<'_, H> {
        let cursor = self.cursor;
        let floor = self.floor.replace(cursor.slots);
        Batch {
            heap: self,
            cursor,
            floor,
        }
    }

    fn slots(&self) -> Result<&[HeapSlot], Fault<H::Error>> {
        let all: &[HeapSlot] = self.slots.as_ref().map_or(&[], AsRef::as_ref);
        all.get(..self.cursor.slots).ok_or(Fault::Capacity)
    }

    fn units(&self) -> Result<&[u16], Fault<H::Error>> {
        let all: &[u16] = self.units.as_ref().map_or(&[], AsRef::as_ref);
        all.get(..self.cursor.units).ok_or(Fault::Capacity)
    }

    fn slot(&self, index: u32) -> Result<Entry, Fault<H::Error>> {
        let slot = self
            .slots()?
            .get(offset(index)?)
            .ok_or(Fault::InvalidState)?;
        Ok(slot.0)
    }

    fn writable(&self, index: usize) -> Result<(), Fault<H::Error>> {
        if index < self.floor.unwrap_or(0) || index >= self.cursor.slots {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn slot_mut(&mut self, index: usize) -> Result<&mut Entry, Fault<H::Error>> {
        self.writable(index)?;
        let all = self.slots.as_mut().ok_or(Fault::Capacity)?.as_mut();
        Ok(&mut all.get_mut(index).ok_or(Fault::Capacity)?.0)
    }

    fn push(&mut self, entry: Entry) -> Result<u32, Fault<H::Error>> {
        let index = self.cursor.slots;
        let id = encode(index)?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let all = self.slots.as_mut().ok_or(Fault::Capacity)?.as_mut();
        all.get_mut(index).ok_or(Fault::Capacity)?.0 = entry;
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
        let roots = self
            .slots
            .as_mut()
            .ok_or(Fault::Capacity)?
            .as_mut()
            .get_mut(..n)
            .ok_or(Fault::Capacity)?;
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
        if name == Intrinsic::ObjectPrototype && object.prototype.is_some() {
            return Err(Fault::InvalidState);
        }
        self.install(name.index(), id.index())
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
        let Entry::Root(Some(id)) = self.slot(encode(name.index())?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(ObjectId::new(id))
    }

    pub fn well_known(&self, name: WellKnownSymbol) -> Result<SymbolId, Fault<H::Error>> {
        let Entry::Root(Some(id)) = self.slot(encode(symbol_index(name)?)?)? else {
            return Err(Fault::InvalidState);
        };
        Ok(SymbolId::new(id))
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
        Ok(SymbolId::new(self.push(Entry::Symbol(description))?))
    }

    pub fn symbol(&self, id: SymbolId) -> Result<Option<StringId>, Fault<H::Error>> {
        match self.slot(id.index())? {
            Entry::Symbol(description) => Ok(description),
            Entry::RegisteredSymbol(key) => Ok(Some(key)),
            Entry::Empty
            | Entry::Root(_)
            | Entry::String { .. }
            | Entry::Object(_)
            | Entry::Property(_) => Err(Fault::InvalidState),
        }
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
        Ok(SymbolId::new(self.push(Entry::RegisteredSymbol(key))?))
    }

    pub fn find_registered_symbol(
        &self,
        host: &H,
        budget: &mut Budget,
        key: StringId,
    ) -> Result<Option<SymbolId>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.string(key)?;
        for (index, slot) in self.slots()?.iter().enumerate() {
            budget.charge(host, Resource::Fuel, 1)?;
            if matches!(slot.0,Entry::RegisteredSymbol(name) if name==key) {
                return Ok(Some(SymbolId::new(encode(index)?)));
            }
        }
        Ok(None)
    }

    pub fn symbol_key(&self, id: SymbolId) -> Result<Option<StringId>, Fault<H::Error>> {
        match self.slot(id.index())? {
            Entry::Symbol(_) => Ok(None),
            Entry::RegisteredSymbol(key) => Ok(Some(key)),
            Entry::Empty
            | Entry::Root(_)
            | Entry::String { .. }
            | Entry::Object(_)
            | Entry::Property(_) => Err(Fault::InvalidState),
        }
    }

    pub fn strings(&self) -> Result<Strings<'_>, Fault<H::Error>> {
        Ok(Strings {
            slots: self.slots()?,
            units: self.units()?,
            last: self.cursor.last_string,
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
        self.strings()?.find(host, budget, units)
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
        budget.charge(host, Resource::Fuel, 1)?;
        let slots: &[HeapSlot] = self.slots.as_ref().map_or(&[], AsRef::as_ref);
        let slots = slots.get(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let units: &mut [u16] = self.units.as_mut().map_or(&mut [], AsMut::as_mut);
        let (units, tail) = units
            .split_at_mut_checked(self.cursor.units)
            .ok_or(Fault::Capacity)?;
        let tail = tail.get_mut(..capacity).ok_or(Fault::Capacity)?;
        for part in tail.chunks_mut(256) {
            budget.charge(host, Resource::Fuel, part.len())?;
            part.fill(0);
        }
        let strings = Strings {
            slots,
            units,
            last: self.cursor.last_string,
        };
        let len = write(strings, tail, budget)?;
        let text = tail.get(..len).ok_or(Fault::Capacity)?;
        if let Some(id) = strings.find(host, budget, text)? {
            return Ok(id);
        }
        let end = self.cursor.units.checked_add(len).ok_or(Fault::Overflow)?;
        let entry = Entry::String {
            start: encode(self.cursor.units)?,
            end: encode(end)?,
            previous: self.cursor.last_string,
        };
        let id = StringId::new(self.push(entry)?);
        self.cursor.last_string = Some(id);
        self.cursor.units = end;
        Ok(id)
    }

    pub fn intern(
        &mut self,
        host: &H,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<StringId, Fault<H::Error>> {
        if let [unit] = units {
            budget.charge(host, Resource::Fuel, 1)?;
            return Ok(string_unit::id(*unit));
        }
        self.create_string(host, budget, units.len(), |_, dest, budget| {
            copy(host, budget, units, dest)?;
            Ok(units.len())
        })
    }

    /// UTF-8 byte length bounds the required UTF-16 capacity.
    pub fn intern_str(
        &mut self,
        host: &H,
        budget: &mut Budget,
        text: &str,
    ) -> Result<StringId, Fault<H::Error>> {
        self.create_string(host, budget, text.len(), |_, dest, budget| {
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
            kind,
            prototype,
            extensible: true,
            last: None,
        };
        Ok(ObjectId::new(self.push(Entry::Object(object))?))
    }

    fn object(&self, id: ObjectId) -> Result<Object, Fault<H::Error>> {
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

    pub fn kind(&self, id: ObjectId) -> Result<ObjectKind, Fault<H::Error>> {
        Ok(self.object(id)?.kind)
    }

    /// Only for trusted VM transitions of internal slots.
    pub fn set_kind(&mut self, id: ObjectId, kind: ObjectKind) -> Result<(), Fault<H::Error>> {
        self.object_mut(id)?.kind = kind;
        Ok(())
    }

    pub fn prototype(&self, id: ObjectId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        Ok(self.object(id)?.prototype)
    }

    pub fn extensible(&self, id: ObjectId) -> Result<bool, Fault<H::Error>> {
        Ok(self.object(id)?.extensible)
    }

    pub fn prevent_extensions(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.object_mut(id)?.extensible = false;
        Ok(())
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
        if object.prototype == prototype {
            return Ok(true);
        }
        let root = self.slots()?.get(Intrinsic::ObjectPrototype.index());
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
            next = self.prototype(parent)?;
        }
        self.object_mut(id)?.prototype = prototype;
        Ok(true)
    }

    pub fn lookup(
        &self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        key: PropertyKey,
    ) -> Result<Option<Descriptor>, Fault<H::Error>> {
        let mut next = Some(id);
        while let Some(id) = next {
            if let Some(descriptor) = self.own(host, budget, id, key)? {
                return Ok(Some(descriptor));
            }
            next = self.prototype(id)?;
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
        let object = self.object(id)?;
        Ok(self
            .locate(host, budget, object, key)?
            .map(|p| p.descriptor))
    }

    fn locate(
        &self,
        host: &H,
        budget: &mut Budget,
        object: Object,
        key: PropertyKey,
    ) -> Result<Option<Located>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        match key {
            PropertyKey::String(id) => {
                let units = self.string(id)?;
                if let ObjectKind::Array { length, writable } = object.kind
                    && units == LENGTH
                {
                    return Ok(Some(Located {
                        index: None,
                        descriptor: length_descriptor(length, writable),
                    }));
                }
                if let ObjectKind::String(id) = object.kind {
                    let text = self.string(id)?;
                    if units == LENGTH {
                        return Ok(Some(Located {
                            index: None,
                            descriptor: length_descriptor(encode(text.len())?, false),
                        }));
                    }
                    if let Some(index) = array_index(units)
                        && let Some(unit) = text.get(offset(index)?)
                    {
                        let string = string_unit::id(*unit);
                        let descriptor = Descriptor {
                            configurable: false,
                            enumerable: true,
                            kind: Kind::Data {
                                value: Value::String(string),
                                writable: false,
                            },
                        };
                        return Ok(Some(Located {
                            index: None,
                            descriptor,
                        }));
                    }
                }
            }
            PropertyKey::Symbol(id) => {
                self.symbol(id)?;
            }
        }
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::Property(property) = self.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            if property.key == key
                && let Some(descriptor) = property.descriptor
            {
                return Ok(Some(Located {
                    index: Some(index),
                    descriptor,
                }));
            }
            next = property.previous;
        }
        Ok(None)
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
        let mut object = self.object(id)?;
        let current = self.locate(host, budget, object, key)?;
        self.check_descriptor(descriptor.complete())?;
        let Some(updated) =
            descriptor.apply(current.map(|p| p.descriptor), object.extensible, |a, b| {
                Ok(a.same_value(b))
            })?
        else {
            return Ok(false);
        };
        if let Some(Located {
            index,
            descriptor: old,
        }) = current
        {
            if let Some(index) = index {
                self.property_mut(id, index)?.descriptor = Some(updated);
            } else if let ObjectKind::Array { length, .. } = object.kind {
                // TODO(anp) apply ArraySetLength after the caller's numeric conversion.
                let Kind::Data { value: old, .. } = old.kind else {
                    return Err(Fault::InvalidState);
                };
                let Kind::Data { value, writable } = updated.kind else {
                    return Err(Fault::InvalidState);
                };
                if !old.same_value_zero(value) {
                    return Err(Fault::Unsupported);
                }
                self.set_kind(id, ObjectKind::Array { length, writable })?;
            }
            return Ok(true);
        }

        if let ObjectKind::Array { length, writable } = object.kind
            && let PropertyKey::String(id) = key
            && let Some(index) = array_index(self.string(id)?)
            && index >= length
        {
            if !writable {
                return Ok(false);
            }
            let length = index.checked_add(1).ok_or(Fault::Overflow)?;
            object.kind = ObjectKind::Array { length, writable };
        }
        let property = Property {
            owner: id,
            key,
            descriptor: Some(updated),
            previous: object.last,
        };
        let index = self.cursor.slots;
        object.last = Some(encode(index)?);
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let slots = self.slots.as_mut().ok_or(Fault::Capacity)?.as_mut();
        let [obj, prop] = slots
            .get_disjoint_mut([offset(id.index())?, index])
            .map_err(|_| Fault::Capacity)?;
        prop.0 = Entry::Property(property);
        obj.0 = Entry::Object(object);
        self.cursor.slots = next;
        Ok(true)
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
        let Some(Located { index, descriptor }) =
            self.locate(host, budget, self.object(id)?, key)?
        else {
            return Ok(true);
        };
        if !descriptor.configurable {
            return Ok(false);
        }
        let index = index.ok_or(Fault::InvalidState)?;
        self.property_mut(id, index)?.descriptor = None;
        Ok(true)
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

impl<H: HeapHost> Default for Heap<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Opaque typed storage for one heap record.
#[derive(Clone, Copy, Default)]
pub struct HeapSlot(Entry);

/// A view limited to published strings. Lone surrogates round-trip unchanged.
#[derive(Clone, Copy)]
pub struct Strings<'a> {
    slots: &'a [HeapSlot],
    units: &'a [u16],
    last: Option<StringId>,
}

impl<'a> Strings<'a> {
    pub fn get(self, id: StringId) -> Option<&'a [u16]> {
        if id.index() >= string_unit::BASE {
            return string_unit::get(id);
        }
        let index = usize::try_from(id.index()).ok()?;
        let Entry::String { start, end, .. } = self.slots.get(index)?.0 else {
            return None;
        };
        self.units
            .get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    }

    fn find<H>(
        self,
        host: &H,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        if let [unit] = units {
            return Ok(Some(string_unit::id(*unit)));
        }
        let mut next = self.last;
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let slot = self
                .slots
                .get(offset(id.index())?)
                .ok_or(Fault::InvalidState)?;
            let Entry::String { previous, .. } = slot.0 else {
                return Err(Fault::InvalidState);
            };
            let current = self.get(id).ok_or(Fault::InvalidState)?;
            next = previous;
            if current.len() != units.len() {
                continue;
            }
            let mut equal = true;
            for (a, b) in current.chunks(256).zip(units.chunks(256)) {
                budget.charge(host, Resource::Fuel, a.len())?;
                if a != b {
                    equal = false;
                    break;
                }
            }
            if equal {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

#[must_use]
pub struct Batch<'a, H: HeapHost> {
    heap: &'a mut Heap<H>,
    cursor: Cursor,
    floor: Option<usize>,
}

impl<'a, H: HeapHost> Batch<'a, H> {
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

    /// Publish together with a trusted internal-slot transition such as
    /// advancing the iterator that produced the newly allocated result.
    pub fn commit_kind(
        self,
        host: &H,
        budget: &mut Budget,
        id: ObjectId,
        kind: ObjectKind,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        self.heap.floor = self.floor;
        self.heap.set_kind(id, kind)?;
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
        let object = self.heap.object(id)?;
        let Some(Located {
            index: Some(index),
            mut descriptor,
        }) = self.heap.locate(host, budget, object, key)?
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
        self.heap.floor = self.floor;
        self.heap.property_mut(id, index)?.descriptor = Some(descriptor);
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
    /// Create only missing global `var` bindings, preserving existing
    /// descriptors and avoiding inherited setters.
    pub fn stage_global_var(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        let key = PropertyKey::String(name);
        if self.locate(host, budget, self.global, key)?.is_some() {
            return Ok(true);
        }
        if !self.global.extensible {
            return Ok(false);
        }
        let descriptor = Descriptor {
            configurable: false,
            ..Descriptor::data(Value::Undefined)
        };
        let property = Property {
            owner: self.id,
            key,
            descriptor: Some(descriptor),
            previous: self.global.last,
        };
        self.global.last = Some(self.batch.push(Entry::Property(property))?);
        Ok(true)
    }

    pub fn commit(self) -> Result<(), Fault<H::Error>> {
        self.batch.heap.floor = None;
        self.batch.heap.object_mut(self.id)?.last = self.global.last;
        self.batch.commit();
        Ok(())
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
    slots: usize,
    units: usize,
    last_string: Option<StringId>,
}

#[derive(Clone, Copy, Default)]
enum Entry {
    #[default]
    Empty,
    Root(Option<u32>),
    String {
        start: u32,
        end: u32,
        previous: Option<StringId>,
    },
    Symbol(Option<StringId>),
    RegisteredSymbol(StringId),
    Object(Object),
    Property(Property),
}

#[derive(Clone, Copy)]
struct Object {
    kind: ObjectKind,
    prototype: Option<ObjectId>,
    extensible: bool,
    last: Option<u32>,
}

#[derive(Clone, Copy)]
struct Property {
    owner: ObjectId,
    key: PropertyKey,
    descriptor: Option<Descriptor>,
    previous: Option<u32>,
}

#[derive(Clone, Copy)]
struct Located {
    index: Option<u32>,
    descriptor: Descriptor,
}

struct Replacement<H: HeapHost> {
    slots: Option<H::HeapSlots>,
    units: Option<H::StringUnits>,
}

#[derive(Default)]
struct Growth {
    old: usize,
    minimum: usize,
    next: usize,
}

impl Growth {
    fn new<E>(old: usize, used: usize, additional: usize, bound: u32) -> Result<Self, Fault<E>> {
        if used > old {
            return Err(Fault::Capacity);
        }
        let minimum = used.checked_add(additional).ok_or(Fault::Overflow)?;
        if minimum <= old {
            return Ok(Self::default());
        }
        let bound = offset(bound)?;
        if minimum > bound {
            return Err(Fault::Overflow);
        }
        let next = old.saturating_mul(2).max(minimum).min(bound);
        Ok(Self { old, minimum, next })
    }
}

/// ECMA-262 integrity levels for own properties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Integrity {
    Sealed,
    Frozen,
}

impl<H: HeapHost> Heap<H> {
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
        let frozen = level == Integrity::Frozen;
        if object.extensible
            || frozen && matches!(object.kind, ObjectKind::Array { writable: true, .. })
        {
            return Ok(false);
        }
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let Entry::Property(property) = self.slot(index)? else {
                return Err(Fault::InvalidState);
            };
            next = property.previous_for(id, index)?;
            if let Some(d) = property.descriptor
                && (d.configurable || frozen && matches!(d.kind, Kind::Data { writable: true, .. }))
            {
                return Ok(false);
            }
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
        let slots = self.slots.as_mut().ok_or(Fault::Capacity)?.as_mut();
        let slots = slots.get_mut(..self.cursor.slots).ok_or(Fault::Capacity)?;
        let Entry::Object(mut object) = slots.get(start).ok_or(Fault::InvalidState)?.0 else {
            return Err(Fault::InvalidState);
        };
        let mut next = object.last;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 2)?;
            let Entry::Property(property) = slots.get(offset(index)?).ok_or(Fault::InvalidState)?.0
            else {
                return Err(Fault::InvalidState);
            };
            next = property.previous_for(id, index)?;
        }
        budget.check(host)?;
        // Commit in the same storage view. No links or slot kinds change
        // during this pass, and no host calls occur after the first write.
        let frozen = level == Integrity::Frozen;
        let mut next = object.last;
        while let Some(index) = next {
            let Entry::Property(property) =
                &mut slots.get_mut(offset(index)?).ok_or(Fault::InvalidState)?.0
            else {
                return Err(Fault::InvalidState);
            };
            if let Some(descriptor) = &mut property.descriptor {
                descriptor.configurable = false;
                if frozen && let Kind::Data { writable, .. } = &mut descriptor.kind {
                    *writable = false;
                }
            }
            next = property.previous;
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

/// Meter and copy a bounded prefix into pre-reserved, unpublished storage.
pub fn copy<H, T>(
    host: &H,
    budget: &mut Budget,
    source: &[T],
    target: &mut [T],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    T: Copy,
{
    let target = target.get_mut(..source.len()).ok_or(Fault::Capacity)?;
    for (src, dst) in source.chunks(256).zip(target.chunks_mut(256)) {
        budget.charge(host, Resource::Fuel, src.len())?;
        // Chunk lengths agree because the two complete slices have equal lengths.
        dst.copy_from_slice(src);
    }
    Ok(())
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

fn byte_size<E>(slots: usize, units: usize) -> Result<usize, Fault<E>> {
    let slots = slots
        .checked_mul(size_of::<HeapSlot>())
        .ok_or(Fault::Overflow)?;
    let units = units.checked_mul(size_of::<u16>()).ok_or(Fault::Overflow)?;
    slots.checked_add(units).ok_or(Fault::Overflow)
}

fn offset<E>(index: u32) -> Result<usize, Fault<E>> {
    usize::try_from(index).map_err(|_| Fault::Overflow)
}

fn encode<E>(index: usize) -> Result<u32, Fault<E>> {
    u32::try_from(index).map_err(|_| Fault::Overflow)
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
