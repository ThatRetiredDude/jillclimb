//! Integer-indexed property operations and numeric conversion for buffer views.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;
use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use binary::{ByteOrder, ElementType, Numeric};
use buffer_builtin::{Backing, Failure, Inputs};
use buffers::{BufferHost, Buffers};
use call::ErrorKind;
use heap::{Heap, HeapHost, ObjectKind};
use length::Length;
use policy::{Budget, Fault, Resource};
use property::{Change, Descriptor, Partial};
use typed_array::TypedArray;
use typed_index::Index;
use value::{ObjectId, Value};

/// A single agent uses little-endian order for typed arrays on every platform.
pub const ORDER: ByteOrder = ByteOrder::Little;

pub struct Views<'a, H: HeapHost + BufferHost + BigIntHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub buffers: &'a mut Buffers<H>,
    pub integers: &'a mut BigInts<H>,
}

impl<H: HeapHost + BufferHost + BigIntHost> Views<'_, H> {
    pub const fn inputs(&mut self) -> Inputs<'_, H> {
        Inputs {
            host: self.host,
            budget: self.budget,
            heap: self.heap,
            buffers: self.buffers,
        }
    }

    /// Resolve a previously checked internal slot and take a fresh witness.
    pub fn indexed(&self, object: ObjectId) -> Result<Indexed, Fault<H::Error>> {
        let ObjectKind::TypedArray { buffer, view } = self.heap.kind(object)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        let shape = self.buffers.get(id)?.0;
        Ok(Indexed {
            view,
            backing: Backing {
                object: buffer,
                id,
                shape,
            },
        })
    }

    /// Collect indexed, named, and symbol property keys in one batch.
    /// Values and accessors remain unevaluated during this operation.
    pub async fn keys(&mut self, object: ObjectId) -> Result<ObjectId, Fault<H::Error>> {
        let host = self.host;
        let shape = self.indexed(object)?.backing.shape;
        let (mut keys, count) = self.heap.typed_keys(host, self.budget, object, shape)?;
        // Each virtual name is also its result position's name. Leave
        // room for the last spelling while the interner checks for reuse.
        let (slots, units) = array_like::list_capacity(count).ok_or(Fault::Overflow)?;
        let units = units.checked_add(10).ok_or(Fault::Overflow)?;
        let length = u32::try_from(count).map_err(|_| Fault::Overflow)?;
        pin!(self.heap.reserve(host, self.budget, slots, units)).await?;
        let mut batch = self.heap.batch();
        let result = array_like::array_from_list(host, self.budget, &mut batch, &[])?;
        for index in 0..length {
            let key = keys
                .next(host, self.budget, &mut batch)?
                .ok_or(Fault::InvalidState)?;
            array_like::create_index(
                host,
                self.budget,
                &mut batch,
                result,
                index,
                key_list::as_value(key),
            )?;
        }
        self.budget.check(host)?;
        batch.commit();
        Ok(result)
    }

    /// After the brand check, distinguish a valid empty view from
    /// an out-of-bounds view or a detached buffer.
    pub fn length(&self, source: ObjectId) -> Result<Option<Length>, Fault<H::Error>> {
        let indexed = self.indexed(source)?;
        let Ok(bounds) = indexed.view.bounds(indexed.backing.shape) else {
            return Ok(None);
        };
        let size = indexed.view.element().size();
        let n = bounds.len().checked_div(size).ok_or(Fault::InvalidState)?;
        Ok(Some(Length::new(n).ok_or(Fault::Overflow)?))
    }

    /// Numeric [[Delete]] returns the inverse of this result.
    pub fn has(&mut self, object: ObjectId, index: Index) -> Result<bool, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        Ok(self.indexed(object)?.range(index).is_some())
    }

    /// A missing element still masks the prototype chain. Present elements
    /// have the descriptor produced by `property::Descriptor::data`.
    pub async fn get(
        &mut self,
        object: ObjectId,
        index: Index,
    ) -> Result<Option<Value>, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let Some(numeric) = self.read(object, index)? else {
            return Ok(None);
        };
        Ok(Some(self.value(numeric).await?))
    }

    /// Publish a fresh descriptor and its integer value together. Guest
    /// code cannot run between reading the element and exposing the result.
    pub async fn describe(
        &mut self,
        object: ObjectId,
        index: Index,
    ) -> Result<Value, Fault<H::Error>> {
        let host = self.host;
        self.budget.charge(host, Resource::Fuel, 1)?;
        let Some(numeric) = self.read(object, index)? else {
            return Ok(Value::Undefined);
        };
        pin!(self.heap.reserve(
            host,
            self.budget,
            descriptor_value::SLOTS,
            descriptor_value::UNITS
        ))
        .await?;
        let mut batch = self.heap.batch();
        let mut stage = |budget: &mut Budget, value| {
            let desc = descriptor_value::from_descriptor(
                host,
                budget,
                &mut batch,
                Descriptor::data(value),
            )?;
            budget.check(host)?;
            Ok(Value::Object(desc))
        };
        let (bits, signed) = match numeric {
            Numeric::Number(n) => {
                let result = stage(self.budget, Value::Number(n))?;
                batch.commit();
                return Ok(result);
            }
            Numeric::BigInt64(bits) => (bits.cast_unsigned(), true),
            Numeric::BigUint64(bits) => (bits, false),
        };
        let result = pin!(self.integers.intern64_with(
            host,
            self.budget,
            bits,
            signed,
            |budget, id| stage(budget, Value::BigInt(id))
        ))
        .await?;
        batch.commit();
        Ok(result)
    }

    /// Retrieve one element after the caller meters an indexed operation.
    pub fn read(&self, object: ObjectId, index: Index) -> Result<Option<Numeric>, Fault<H::Error>> {
        let indexed = self.indexed(object)?;
        let Some(range) = indexed.range(index) else {
            return Ok(None);
        };
        let bytes = self.buffers.get(indexed.backing.id)?.1;
        let raw = bytes.get(range).ok_or(Fault::Capacity)?;
        let value = indexed
            .view
            .element()
            .get(raw, ORDER)
            .map_err(|_| Fault::InvalidState)?;
        Ok(Some(value))
    }

    /// Direct receiver [[Set]] coerces even when the element does not exist.
    pub fn set(
        &mut self,
        object: ObjectId,
        index: Index,
        value: Value,
    ) -> Result<(), Failure<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let indexed = self.indexed(object)?;
        let element = indexed.view.element();
        let numeric = self.numeric(element, value)?;
        let Some(range) = indexed.range(index) else {
            return Ok(());
        };
        let bytes = self.buffers.get_mut(indexed.backing.id)?.1;
        let raw = bytes.get_mut(range).ok_or(Fault::Capacity)?;
        self.budget.check(self.host)?;
        element
            .set(raw, ORDER, numeric)
            .map_err(|_| Fault::InvalidState)?;
        Ok(())
    }

    /// `[[DefineOwnProperty]]` rejects a missing element or incompatible
    /// attributes *before* attempting value conversion.
    pub fn define(
        &mut self,
        object: ObjectId,
        index: Index,
        desc: Partial,
    ) -> Result<bool, Failure<H::Error>> {
        if !self.can_define(object, index, desc)? {
            return Ok(false);
        }
        if let Change::Data {
            value: Some(value), ..
        } = desc.change
        {
            self.set(object, index, value)?;
        }
        Ok(true)
    }

    /// Check the complete descriptor before suspending for value conversion.
    /// An accepted write still needs a fresh buffer witness after that call.
    pub fn can_define(
        &mut self,
        object: ObjectId,
        index: Index,
        desc: Partial,
    ) -> Result<bool, Fault<H::Error>> {
        Ok(self.has(object, index)?
            && desc.configurable != Some(false)
            && desc.enumerable != Some(false)
            && !matches!(
                desc.change,
                Change::Accessor { .. }
                    | Change::Data {
                        writable: Some(false),
                        ..
                    }
            ))
    }

    pub fn numeric(
        &mut self,
        element: ElementType,
        value: Value,
    ) -> Result<Numeric, Failure<H::Error>> {
        numeric(
            self.host,
            self.budget,
            self.heap,
            self.integers,
            element,
            value,
        )
    }

    /// Intern the result of a read only after all bounds checks have passed.
    pub async fn value(&mut self, numeric: Numeric) -> Result<Value, Fault<H::Error>> {
        let (bits, signed) = match numeric {
            Numeric::Number(n) => return Ok(Value::Number(n)),
            Numeric::BigInt64(n) => (n.cast_unsigned(), true),
            Numeric::BigUint64(n) => (n, false),
        };
        let id = self
            .integers
            .intern64(self.host, self.budget, bits, signed)
            .await?;
        Ok(Value::BigInt(id))
    }
}

/// A local view of a buffer, valid until a resize, transfer or guest call.
#[derive(Clone, Copy, Debug)]
pub struct Indexed {
    pub view: TypedArray,
    pub backing: Backing,
}

impl Indexed {
    pub fn range(self, index: Index) -> Option<Range<usize>> {
        match index {
            Index::At(position) => self.view.index(self.backing.shape, position),
            Index::Invalid => None,
        }
    }
}

/// Primitive conversion cannot suspend, call guest code or allocate. The
/// caller may hold provisional destination bytes in a different store.
pub fn numeric<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    element: ElementType,
    value: Value,
) -> Result<Numeric, Failure<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if element.is_bigint() {
        let bits = bigint_builtin::to_biguint64(host, budget, heap, integers, value)?
            .map_err(Failure::Guest)?;
        return Ok(Numeric::BigUint64(bits));
    }
    let n = coerce::to_number(host, budget, heap, value)?.ok_or(Failure::Guest(ErrorKind::Type))?;
    Ok(Numeric::Number(n))
}
