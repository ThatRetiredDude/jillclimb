//! ECMAScript iterator result construction.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, IteratorField};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, RealmId, StringId, Value};

/// Upper bound including the object, both properties and both names.
pub const SLOTS: usize = 5;
/// Upper bound for the UTF-16 spellings of "value" and "done".
pub const UNITS: usize = 9;

/// Realms of a built-in generator and its current `next` or `return` method.
/// Validation and an initial return run in the method. Actual resumptions
/// enter the generator body, including its protocol reads and errors.
#[derive(Clone, Copy, Debug)]
pub struct Resumption {
    method: RealmId,
    active: RealmId,
}

impl Resumption {
    pub const fn new(method: RealmId) -> Self {
        Self {
            method,
            active: method,
        }
    }

    pub fn enter<H>(
        &mut self,
        heap: &mut Heap<H>,
        iterator: ObjectId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let active = heap.realm_of(iterator)?;
        heap.enter_realm(active)?;
        self.active = active;
        Ok(())
    }

    /// Returning from a guest callback reactivates the native method.
    /// Select the interrupted body before processing that callback's result.
    pub fn activate<H>(self, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.enter_realm(self.active)
    }

    /// A yield constructs the result before returning to the method.
    /// Completion constructs it after returning. Restore the method
    /// before committing the result and the iterator state.
    pub fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        value: Value,
        done: bool,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if batch.realm() != self.active {
            return Err(Fault::InvalidState);
        }
        if done {
            batch.enter_realm(self.method)?;
            create(host, budget, batch, value, true)
        } else {
            let result = create(host, budget, batch, value, false)?;
            batch.enter_realm(self.method)?;
            Ok(result)
        }
    }
}

struct Names {
    value: Option<StringId>,
    done: Option<StringId>,
}

impl Names {
    fn find<H>(host: &H, budget: &mut Budget, heap: &Heap<H>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self {
            value: heap.find(host, budget, IteratorField::Value.units())?,
            done: heap.find(host, budget, IteratorField::Done.units())?,
        })
    }

    const fn capacity(&self) -> (usize, usize) {
        match (self.value, self.done) {
            (Some(_), Some(_)) => (3, 0),
            (Some(_), None) => (4, IteratorField::Done.units().len()),
            (None, Some(_)) => (4, IteratorField::Value.units().len()),
            (None, None) => (SLOTS, UNITS),
        }
    }

    fn create<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
        done: bool,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(value)?;
        let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
        let mut batch = heap.batch();
        let result = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
        for (existing, name, data) in [
            (self.value, IteratorField::Value, value),
            (self.done, IteratorField::Done, Value::Boolean(done)),
        ] {
            // Initialized realms retain both names. A missing spelling on a
            // bare heap must roll back with the object and its properties.
            let id = if let Some(id) = existing {
                id
            } else {
                batch.intern(host, budget, name.units())?
            };
            let key = PropertyKey::String(id);
            if !batch.define(host, budget, result, key, Descriptor::data(data).into())? {
                return Err(Fault::InvalidState);
            }
        }
        budget.check(host)?;
        batch.commit();
        Ok(result)
    }
}

/// Create a standalone result when there is no outer batch.
pub async fn result<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    done: bool,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let names = Names::find(host, budget, heap)?;
    let (slots, units) = names.capacity();
    pin!(heap.reserve(host, budget, slots, units)).await?;
    Ok(Value::Object(
        names.create(host, budget, heap, value, done)?,
    ))
}

/// Advance a built-in iterator specified by `CreateIteratorFromClosure`.
/// `GeneratorYield` creates the result in the iterator's captured realm.
/// `GeneratorStart` and `GeneratorResume` create completion results in the
/// calling method's realm. Publish the new state and result together.
pub fn advance<H, T>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    iterator: ObjectId,
    state: ObjectKind,
    item: Option<T>,
    payload: impl FnOnce(&H, &mut Budget, &mut Heap<H>, T) -> Result<Value, Fault<H::Error>>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut batch = heap.batch();
    let mut context = Resumption::new(batch.realm());
    let (value, done) = if let Some(item) = item {
        context.enter(&mut batch, iterator)?;
        (payload(host, budget, &mut batch, item)?, false)
    } else {
        (Value::Undefined, true)
    };
    let result = context.create(host, budget, &mut batch, value, done)?;
    batch.commit_kind(host, budget, iterator, state)?;
    Ok(result)
}

/// `CreateIteratorResultObject`, with rollback on failure. A caller can
/// include both the result and its payload in an outer heap transaction.
pub fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    done: bool,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    Names::find(host, budget, heap)?.create(host, budget, heap, value, done)
}
