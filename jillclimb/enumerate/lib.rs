//! ECMA-262 §14.7.5.9–10. Snapshot each object's string keys on its
//! first visit. Look up descriptors again when consuming the snapshot.
#![no_std]
#![forbid(unsafe_code)]

use heap::{Batch, ForIn, ForInId, ForInList, Heap, HeapHost, ObjectKind};
use policy::{Budget, Fault, Resource};
use to_object::to_object_in;
use value::{ObjectId, PropertyKey, StringId, Value};

struct Cursor {
    iterator: ForInId,
    state: ForIn,
}

impl Cursor {
    /// One step can pass through several objects without yielding. Reserve
    /// enough for that case so the whole step can commit in one batch.
    fn capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut slots = 0usize;
        let mut units = 0usize;
        let mut object = self.state.object;
        if self.state.pending.is_some() {
            let mut pending = self.state.pending;
            while let Some(id) = pending {
                budget.charge(host, Resource::Fuel, 1)?;
                pending = heap.for_in_key(self.iterator, id, ForInList::Pending)?.next;
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
            object = heap.prototype(object.ok_or(Fault::InvalidState)?)?;
        }
        while let Some(id) = object {
            let count = heap.own_key_count(host, budget, id)?;
            // Pending and visited lists use at most one record each per key.
            slots = slots
                .checked_add(count.checked_mul(2).ok_or(Fault::Overflow)?)
                .ok_or(Fault::Overflow)?;
            let kind = heap.kind(id)?;
            let synthetic = if let ObjectKind::String(text) = kind {
                heap.string(text)?
                    .len()
                    .checked_add(1)
                    .ok_or(Fault::Overflow)?
            } else {
                usize::from(matches!(kind, ObjectKind::Array { .. }))
            };
            // Virtual array/string length and decimal index names may need
            // interning. A u32 index has at most ten decimal digits.
            slots = slots.checked_add(synthetic).ok_or(Fault::Overflow)?;
            units = units
                .checked_add(synthetic.checked_mul(10).ok_or(Fault::Overflow)?)
                .ok_or(Fault::Overflow)?;
            object = heap.prototype(id)?;
        }
        Ok((slots, units))
    }

    fn capture<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        object: ObjectId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut keys = batch.own_keys(host, budget, object)?;
        let mut tail = None;
        while let Some(key) = keys.next(host, budget, batch)? {
            if let PropertyKey::String(name) = key {
                let id = batch.push_for_in_key(
                    host,
                    budget,
                    self.iterator,
                    ForInList::Pending,
                    name,
                    tail,
                )?;
                self.state.pending.get_or_insert(id);
                tail = Some(id);
            }
        }
        Ok(())
    }

    fn seen<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut next = self.state.visited;
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let key = heap.for_in_key(self.iterator, id, ForInList::Visited)?;
            if key.name == name {
                return Ok(true);
            }
            next = key.next;
        }
        Ok(false)
    }

    fn advance<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(object) = self.state.object {
            if self.state.pending.is_none() {
                self.capture(host, budget, batch, object)?;
            }
            while let Some(id) = self.state.pending {
                budget.charge(host, Resource::Fuel, 1)?;
                let key = batch.for_in_key(self.iterator, id, ForInList::Pending)?;
                self.state.pending = key.next;
                if self.seen(host, budget, batch, key.name)? {
                    continue;
                }
                let Some(desc) = batch.own(host, budget, object, PropertyKey::String(key.name))?
                else {
                    continue;
                };
                // A non-enumerable own property still shadows inherited names.
                self.state.visited = Some(batch.push_for_in_key(
                    host,
                    budget,
                    self.iterator,
                    ForInList::Visited,
                    key.name,
                    self.state.visited,
                )?);
                if desc.enumerable {
                    return Ok(Value::String(key.name));
                }
            }
            self.state.object = batch.prototype(object)?;
        }
        self.state.visited = None;
        Ok(Value::Undefined)
    }
}

/// The nullish case starts already exhausted. Primitive wrappers and the
/// iterator become visible together, even if the host cancels construction.
pub async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let slots = if matches!(object, Value::Null | Value::Undefined | Value::Object(_)) {
        1
    } else {
        2
    };
    heap.reserve(host, budget, slots, 0).await?;
    let mut batch = heap.batch();
    let object = to_object_in(host, budget, &mut batch, object)?;
    let id = batch.start_for_in(host, budget, object)?;
    budget.check(host)?;
    batch.commit();
    // The private frame slot has the same storage type as an ordinary
    // register. This index cannot resolve as any ECMAScript value.
    Ok(Value::Object(ObjectId::new(id.0)))
}

/// Return a string key or undefined on exhaustion. No guest property or
/// method on the iterator controls traversal or grants access to its state.
pub async fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    enumerator: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(iterator) = enumerator else {
        return Err(Fault::InvalidState);
    };
    let iterator = ForInId(iterator.index());
    let state = heap.for_in(iterator)?;
    let ForIn {
        object,
        pending,
        visited,
    } = state;
    let Some(current) = object else {
        if pending.is_some() || visited.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        return Ok(Value::Undefined);
    };
    if pending.is_some() && visited.is_none() {
        return Err(Fault::InvalidState);
    }
    if let Some(head) = visited {
        heap.for_in_key(iterator, head, ForInList::Visited)?;
    }
    let mut cursor = Cursor { iterator, state };
    if pending.is_none() && visited.is_some() {
        // The previous step yielded this level's final key. Read the
        // prototype now, after any change made by the intervening loop body.
        cursor.state.object = heap.prototype(current)?;
    }
    let (slots, units) = cursor.capacity(host, budget, heap)?;
    heap.reserve(host, budget, slots, units).await?;
    let mut batch = heap.batch();
    let value = cursor.advance(host, budget, &mut batch)?;
    batch.commit_for_in(host, budget, iterator, cursor.state)?;
    Ok(value)
}
