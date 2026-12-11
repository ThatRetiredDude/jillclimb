//! Ordered property keys supplied by an exotic object.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, create_index, list_capacity};
use jillclimb_heap::{Heap, HeapHost, KeyBuilder, Keys, ObjectKind};
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// A complete, duplicate-free trap result. Its owner retains the active
/// scratch frame until all invariant checks and publication have finished.
#[derive(Clone, Copy, Debug)]
pub struct List {
    keys: Keys,
    length: usize,
}

impl List {
    /// Run only after the last indexed read. A later getter's throw takes
    /// precedence over earlier duplicate keys. Strings are interned.
    pub fn distinct<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut keys: Keys,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        keys.rewind();
        let mut cursor = keys;
        let mut length = 0usize;
        while let Some(key) = cursor.next(host, budget, heap)? {
            if includes(host, budget, heap, cursor, key)? {
                return Ok(None);
            }
            length = length.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(Some(Self { keys, length }))
    }

    pub const fn keys(self) -> Keys {
        self.keys
    }

    pub const fn length(self) -> usize {
        self.length
    }

    pub fn contains<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        key: PropertyKey,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        includes(host, budget, heap, self.keys, key)
    }

    /// Publish in trap order, including interleaved strings and symbols.
    pub async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.keys.check(heap)?;
        let (slots, units) = list_capacity(self.length).ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let array = array_from_list(host, budget, &mut batch, &[])?;
        let mut keys = self.keys;
        let length = u32::try_from(self.length).map_err(|_| Fault::Overflow)?;
        for index in 0..length {
            let key = keys
                .next(host, budget, &batch)?
                .ok_or(Fault::InvalidState)?;
            create_index(host, budget, &mut batch, array, index, key.value())?;
        }
        if keys.next(host, budget, &batch)?.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        batch.commit();
        Ok(array)
    }
}

/// The fresh array returned by an original Reflect.ownKeys invocation.
/// Only use this for internal calls. Guest trap results require ordinary
/// length and indexed reads, including getters and inherited properties.
#[derive(Clone, Copy, Debug)]
pub struct Array {
    id: ObjectId,
    length: u32,
    next: u32,
}

impl Array {
    pub fn new<H>(heap: &Heap<H>, value: Value) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Value::Object(id) = value else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Array { length, .. } = heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            id,
            length,
            next: 0,
        })
    }

    pub const fn length(self) -> u32 {
        self.length
    }

    /// Search all captured keys, independently of descriptor traversal.
    pub fn contains<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        key: PropertyKey,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.next = 0;
        while let Some(candidate) = self.next(host, budget, heap)? {
            if candidate == key {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Acquire the same temporary list used for ordinary own properties.
    /// The caller owns the returned frame and must release or transfer it.
    pub async fn capture<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        excluded: &[Value],
    ) -> Result<Keys, Fault<H::Error>>
    where
        H: HeapHost,
    {
        for &value in excluded {
            budget.charge_fuel(host, 1).await?;
            if PropertyKey::from_value(value).is_none() {
                return Err(Fault::InvalidState);
            }
            heap.check_value(value)?;
        }
        let mut builder = KeyBuilder::begin(host, budget, heap)?;
        let mut scope = KeyScope::new(builder.keys(), budget, heap)?;
        let (budget, heap) = scope.parts();
        'keys: while let Some(key) = self.next(host, budget, heap)? {
            for &exclude in excluded {
                budget.charge_fuel(host, 1).await?;
                if PropertyKey::from_value(exclude) == Some(key) {
                    continue 'keys;
                }
            }
            pin!(builder.push(host, budget, heap, key)).await?;
        }
        budget.check(host)?;
        scope.transfer()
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
        budget.charge(host, Resource::Fuel, 1)?;
        if self.next == self.length {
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

fn includes<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    mut keys: Keys,
    wanted: PropertyKey,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    while let Some(key) = keys.next(host, budget, heap)? {
        if wanted == key {
            return Ok(true);
        }
    }
    Ok(false)
}
