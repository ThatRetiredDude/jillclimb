//! Integer-indexed property operations and numeric conversion for buffer views.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::{ByteOrder, ElementType, Numeric};
use jillclimb_buffer_builtin::{Backing, Failure, Inputs};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Change, Descriptor, Element, Kind, Partial};
use jillclimb_typed_array::TypedArray;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};

/// All agents use little-endian order for typed arrays on every platform.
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

    /// Validate a typed array method receiver before any guest effects.
    /// Capture only its initial length. Later element reads need fresh bounds.
    pub fn receiver(
        &mut self,
        call: Call<'_>,
    ) -> Result<Option<(ObjectId, Length)>, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let Value::Object(object) = call.receiver else {
            return Ok(None);
        };
        if call.new_target.is_some()
            || !matches!(self.heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            return Ok(None);
        }
        let Some(length) = self.length(object)? else {
            return Ok(None);
        };
        Ok(Some((object, length)))
    }

    /// Resolve a previously checked internal slot and take a fresh witness.
    pub fn indexed(&self, object: ObjectId) -> Result<Indexed, Fault<H::Error>> {
        let ObjectKind::TypedArray { buffer, view } = self.heap.kind(object)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        let shape = self.buffers.shape(self.host, id)?;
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
        let (slots, units) = jillclimb_array_like::list_capacity(count).ok_or(Fault::Overflow)?;
        let units = units.checked_add(10).ok_or(Fault::Overflow)?;
        let length = u32::try_from(count).map_err(|_| Fault::Overflow)?;
        pin!(self.heap.reserve(host, self.budget, slots, units)).await?;
        let mut batch = self.heap.batch();
        let result = jillclimb_array_like::array_from_list(host, self.budget, &mut batch, &[])?;
        for index in 0..length {
            let key = keys
                .next(host, self.budget, &mut batch)?
                .ok_or(Fault::InvalidState)?;
            jillclimb_array_like::create_index(
                host,
                self.budget,
                &mut batch,
                result,
                index,
                key.value(),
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

    pub fn is_immutable(&self, object: ObjectId) -> Result<bool, Fault<H::Error>> {
        Ok(self.indexed(object)?.backing.shape.is_immutable())
    }

    /// A missing element still masks the prototype chain.
    pub async fn get(
        &mut self,
        object: ObjectId,
        index: Index,
    ) -> Result<Option<Value>, Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await?;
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
        self.budget.charge_fuel(host, 1).await?;
        let Some(numeric) = self.read(object, index)? else {
            return Ok(Value::Undefined);
        };
        let writable = !self.is_immutable(object)?;
        pin!(self.heap.reserve(
            host,
            self.budget,
            jillclimb_descriptor_value::SLOTS,
            jillclimb_descriptor_value::UNITS
        ))
        .await?;
        let mut batch = self.heap.batch();
        let mut stage = |budget: &mut Budget, value| {
            let desc = jillclimb_descriptor_value::from_descriptor(
                host,
                budget,
                &mut batch,
                Descriptor {
                    configurable: writable,
                    enumerable: true,
                    kind: Kind::Data { value, writable },
                },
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
        let mut bytes = [0; 8];
        let raw = bytes.get_mut(..range.len()).ok_or(Fault::InvalidState)?;
        self.buffers
            .read(self.host, indexed.backing.id, range, raw)?;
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
        if indexed.backing.shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let element = indexed.view.element();
        let numeric = self.numeric(element, value)?;
        let Some(range) = indexed.range(index) else {
            return Ok(());
        };
        let mut bytes = [0; 8];
        let raw = bytes.get_mut(..range.len()).ok_or(Fault::InvalidState)?;
        element
            .set(raw, ORDER, numeric)
            .map_err(|_| Fault::InvalidState)?;
        self.buffers
            .write(self.host, self.budget, indexed.backing.id, range, raw)?;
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
        match self.prepare_define(object, index, desc)? {
            Definition::Reject => Ok(false),
            Definition::Unchanged => Ok(true),
            Definition::Write(value) => {
                self.set(object, index, value)?;
                Ok(true)
            }
        }
    }

    /// Indexed elements cannot change attributes. Immutable elements
    /// accept a value only when it is already `SameValue`, without coercion.
    pub fn prepare_define(
        &mut self,
        object: ObjectId,
        index: Index,
        desc: Partial,
    ) -> Result<Definition, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let indexed = self.indexed(object)?;
        if indexed.range(index).is_none() {
            return Ok(Definition::Reject);
        }
        let writable = !indexed.backing.shape.is_immutable();
        if desc.configurable.is_some_and(|flag| flag != writable) || desc.enumerable == Some(false)
        {
            return Ok(Definition::Reject);
        }
        let value = match desc.change {
            Change::Generic => None,
            Change::Accessor { .. } => return Ok(Definition::Reject),
            Change::Data {
                value,
                writable: flag,
            } => {
                if flag.is_some_and(|flag| flag != writable) {
                    return Ok(Definition::Reject);
                }
                value
            }
        };
        let Some(value) = value else {
            return Ok(Definition::Unchanged);
        };
        if writable {
            return Ok(Definition::Write(value));
        }
        let current = self.read(object, index)?.ok_or(Fault::InvalidState)?;
        if self.same_value(current, value)? {
            Ok(Definition::Unchanged)
        } else {
            Ok(Definition::Reject)
        }
    }

    /// Compare an element without interning a new integer or narrowing
    /// the comparison operand modulo the element width.
    pub fn same_value(&self, actual: Numeric, wanted: Value) -> Result<bool, Fault<H::Error>> {
        let (bits, negative) = match actual {
            Numeric::Number(n) => return Ok(Value::Number(n).same_value(wanted)),
            Numeric::BigInt64(n) => (n.cast_unsigned(), n < 0),
            Numeric::BigUint64(n) => (n, false),
        };
        let Value::BigInt(id) = wanted else {
            return Ok(false);
        };
        let integer = self.integers.get(id)?;
        Ok(integer.negative() == negative
            && integer.limbs().len() <= 2
            && self.integers.bits64(id)? == bits)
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

/// Only a writable element can require further numeric coercion.
pub enum Definition {
    Reject,
    Unchanged,
    Write(Value),
}

/// A local view of a buffer, valid until a resize, transfer or guest call.
#[derive(Clone, Copy, Debug)]
pub struct Indexed {
    pub view: TypedArray,
    pub backing: Backing,
}

impl Indexed {
    /// The witness contains bounds and buffer flags. Computing attributes
    /// here cannot read an element or intern its value in the `BigInt` store.
    pub fn attributes(self, index: Index) -> Option<Element> {
        self.range(index)?;
        Some(if self.backing.shape.is_immutable() {
            Element::Immutable
        } else {
            Element::Mutable
        })
    }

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
        let bits = jillclimb_bigint_builtin::to_biguint64(host, budget, heap, integers, value)?
            .map_err(Failure::Guest)?;
        return Ok(Numeric::BigUint64(bits));
    }
    let n = jillclimb_coerce::to_number(host, budget, heap, value)?
        .ok_or(Failure::Guest(ErrorKind::Type))?;
    Ok(Numeric::Number(n))
}
