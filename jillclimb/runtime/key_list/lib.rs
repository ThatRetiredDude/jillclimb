//! Ordered property keys supplied by an exotic object.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{ArrayIndex, array_from_list, create_index, list_capacity};
use jillclimb_heap::{Heap, HeapHost, KeyArray, KeyReply, Keys};
use jillclimb_key_scope::{BuildingKeys, KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// A suspended invariant check keeps the distinct list and its length
/// together, but cannot read or publish it until the reply is admitted.
#[derive(Clone, Copy, Debug)]
pub struct Reported {
    keys: KeyReply,
    length: usize,
}

impl Reported {
    pub fn suspend<H, R>(list: List, scope: KeyScope<'_, H, R>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
        R: KeyOwner,
    {
        Ok(Self {
            keys: scope.suspend(list.keys)?,
            length: list.length,
        })
    }

    pub fn resume<H>(self, budget: &Budget, heap: &mut Heap<H>) -> Result<List, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(List {
            keys: self.keys.resume(budget, heap)?,
            length: self.length,
        })
    }
}

impl KeyOwner for Reported {
    fn retained(&self) -> Retained {
        Retained::reply(self.keys)
    }
}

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
    pub async fn distinct<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut keys: Keys,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        keys.rewind();
        let length = pin!(keys.index(host, budget, heap)).await?;
        Ok(length.map(|length| Self { keys, length }))
    }

    pub const fn keys(self) -> Keys {
        self.keys
    }

    pub const fn length(self) -> usize {
        self.length
    }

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
        self.keys.match_key(host, budget, heap, key)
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
        for index in ArrayIndex::below(length) {
            budget.enter(host).await?;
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
    array: KeyArray,
}

impl Array {
    pub fn new<H>(heap: &mut Heap<H>, value: Value) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Value::Object(id) = value else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            array: KeyArray::open(heap, id)?,
        })
    }

    pub const fn consumed(self) -> u32 {
        self.array.consumed()
    }

    pub const fn length(self) -> u32 {
        self.array.length()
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
        self.array.check(heap, budget)?;
        for &value in excluded {
            budget.charge_fuel(host, 1).await?;
            if PropertyKey::from_value(value).is_none() {
                return Err(Fault::InvalidState);
            }
            heap.check_value(value)?;
        }
        let mut builder = BuildingKeys::begin(host, budget, heap)?;
        'keys: loop {
            let (budget, heap) = builder.read();
            let Some(key) = self.next(host, budget, heap)? else {
                break;
            };
            for &exclude in excluded {
                budget.charge_fuel(host, 1).await?;
                if PropertyKey::from_value(exclude) == Some(key) {
                    continue 'keys;
                }
            }
            pin!(builder.push(key)).await?;
        }
        builder.transfer()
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
        self.array.next(host, budget, heap)
    }
}
