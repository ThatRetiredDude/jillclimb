//! Integer-indexed property operations and numeric conversion for buffer views.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_binary::{ByteOrder, Element, ElementType, Input, Numeric};
use jillclimb_buffer_builtin::{Backing, Failure, Inputs};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Change, Element as ElementAttributes, Partial};
use jillclimb_typed_array::TypedArray;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};

/// All agents use little-endian order for typed arrays on every platform.
pub const ORDER: ByteOrder = ByteOrder::Little;

/// Retain the object, numeric representation and any required integer table
/// together across observable guest conversions. Bounds remain live.
#[derive(Clone, Copy, Debug)]
pub struct PendingElement {
    object: PendingGetter<Target>,
    element: ElementType,
}

impl PendingElement {
    pub fn new<H>(
        state: &mut Views<'_, H>,
        object: ObjectId,
        element: ElementType,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let target = if element.is_bigint() {
            state.integers.check_account(state.budget)?;
            Target::BigInt(state.integers.suspend(object)?)
        } else {
            Target::Number(object)
        };
        Ok(Self {
            object: state.heap.suspend_getter(target)?,
            element,
        })
    }

    pub const fn element(&self) -> ElementType {
        self.element
    }

    pub fn enter<H>(&self, state: &Views<'_, H>) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // An unallocated replacement has no payer to distinguish it.
        state.heap.check_buffers(state.buffers)?;
        state.buffers.check_payer(state.budget)?;
        match self.object.enter(state.heap)? {
            Target::Number(object) => Ok(object),
            Target::BigInt(pending) => {
                state.integers.check_account(state.budget)?;
                pending.enter(state.integers)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Number(ObjectId),
    BigInt(PendingIntegers<ObjectId>),
}

/// A branded unsigned byte view. Its bounds can change across guest calls.
#[derive(Clone, Copy, Debug)]
pub struct Uint8Receiver(ObjectId);

impl Uint8Receiver {
    pub fn new<H>(heap: &Heap<H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Object(object) = value
            && let ObjectKind::TypedArray { view, .. } = heap.kind(object)?
            && view.element() == ElementType::Uint8
        {
            return Ok(Self(object));
        }
        Err(Failure::Guest(ErrorKind::Type))
    }

    pub const fn id(self) -> ObjectId {
        self.0
    }
}

/// Reject immutable backing before any guest effects. Bounds still need
/// to be sampled after argument conversions or option getters.
#[derive(Clone, Copy, Debug)]
pub struct WritableUint8(Uint8Receiver);

impl WritableUint8 {
    pub fn new<H>(state: &Views<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let receiver = Uint8Receiver::new(state.heap, value)?;
        if state.indexed(receiver.id())?.backing.shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(Self(receiver))
    }

    pub const fn id(self) -> ObjectId {
        self.0.id()
    }
}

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

    fn charge(&mut self) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(self.budget)?;
        self.budget.charge(self.host, Resource::Fuel, 1)
    }

    /// Validate a typed array method receiver before any guest effects.
    /// Capture only its initial length. Later element reads need fresh bounds.
    pub fn receiver(
        &mut self,
        call: Call<'_>,
    ) -> Result<Option<(ObjectId, Length)>, Fault<H::Error>> {
        self.charge()?;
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
        let shape = self.heap.buffer_shape(self.host, self.buffers, id)?;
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
        let (count, mut keys) = pin!(
            self.heap
                .typed_keys(host, self.budget, object, self.buffers)
        )
        .await?;
        // Each virtual name is also its result position's name. Leave
        // room for the last spelling while the interner checks for reuse.
        let (slots, units) = jillclimb_array_like::list_capacity(count).ok_or(Fault::Overflow)?;
        let units = units.checked_add(10).ok_or(Fault::Overflow)?;
        pin!(self.heap.reserve(host, self.budget, slots, units)).await?;
        let mut batch = self.heap.batch();
        let result = jillclimb_array_like::array_from_list(host, self.budget, &mut batch, &[])?;
        loop {
            let item = pin!(keys.next(host, self.budget, &mut batch)).await?;
            let Some((index, key)) = item else { break };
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
        self.charge()?;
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
        self.heap.check_payer(self.budget)?;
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
        self.heap.check_payer(self.budget)?;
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
        let (bits, signed) = match numeric {
            Numeric::Number(n) => {
                return jillclimb_bigint_result::Element::Immediate(
                    host,
                    self.budget,
                    Value::Number(n),
                )
                .descriptor(self.heap, writable);
            }
            Numeric::BigInt64(bits) => (bits.cast_unsigned(), true),
            Numeric::BigUint64(bits) => (bits, false),
        };
        let prepared = pin!(self.integers.prepare64(host, self.budget, bits, signed)).await?;
        jillclimb_bigint_result::Element::Integer(prepared).descriptor(self.heap, writable)
    }

    /// Retrieve one element after the caller meters an indexed operation.
    pub fn read(&self, object: ObjectId, index: Index) -> Result<Option<Numeric>, Fault<H::Error>> {
        let indexed = self.indexed(object)?;
        let Some(range) = indexed.range(index) else {
            return Ok(None);
        };
        let mut raw = indexed.view.element().zero();
        self.buffers
            .read(self.host, indexed.backing.id, range, raw.bytes_mut())?;
        Ok(Some(raw.decode(ORDER)))
    }

    /// Direct receiver [[Set]] coerces even when the element does not exist.
    pub fn set(
        &mut self,
        object: ObjectId,
        index: Index,
        value: Value,
    ) -> Result<(), Failure<H::Error>> {
        self.charge()?;
        let indexed = self.indexed(object)?;
        if indexed.backing.shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let element = indexed.view.element();
        let mut raw = element.zero();
        self.encode(&mut raw, value)?;
        let Some(range) = indexed.range(index) else {
            return Ok(());
        };
        raw.reorder(ORDER);
        self.buffers.write(
            self.host,
            self.budget,
            indexed.backing.id,
            range,
            raw.bytes(),
        )?;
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
        self.charge()?;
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
            Change::Writable(flag) if flag == writable => None,
            Change::Writable(_)
            | Change::Getter(_)
            | Change::Setter(_)
            | Change::Accessors { .. } => return Ok(Definition::Reject),
            Change::Data {
                value,
                writable: flag,
            } => {
                if flag.is_some_and(|flag| flag != writable) {
                    return Ok(Definition::Reject);
                }
                Some(value)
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

    /// Coerce directly into one little-endian element. Both input slots
    /// borrow only the local bytes, never the backing store.
    pub fn encode(&mut self, element: &mut Element, value: Value) -> Result<(), Failure<H::Error>> {
        encode(
            self.host,
            self.budget,
            self.heap,
            self.integers,
            element.input(),
            value,
        )
    }

    pub fn numeric(
        &mut self,
        element: ElementType,
        value: Value,
    ) -> Result<Numeric, Failure<H::Error>> {
        if element.is_bigint() {
            let bits = bigint(self.host, self.budget, self.heap, self.integers, value)?;
            Ok(Numeric::BigUint64(bits))
        } else {
            Ok(Numeric::Number(number(
                self.host,
                self.budget,
                self.heap,
                value,
            )?))
        }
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
    pub fn attributes(self, index: Index) -> Option<ElementAttributes> {
        self.range(index)?;
        Some(if self.backing.shape.is_immutable() {
            ElementAttributes::Immutable
        } else {
            ElementAttributes::Mutable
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
pub fn encode<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    slot: Input<'_>,
    value: Value,
) -> Result<(), Failure<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    match slot {
        Input::Number(slot) => slot.set(number(host, budget, heap, value)?),
        Input::BigInt(slot) => slot.set(bigint(host, budget, heap, integers, value)?),
    }
    Ok(())
}

fn number<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<f64, Failure<H::Error>>
where
    H: HeapHost,
{
    jillclimb_coerce::to_number(host, budget, heap, value)?.ok_or(Failure::Guest(ErrorKind::Type))
}

fn bigint<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    integers: &BigInts<H>,
    value: Value,
) -> Result<u64, Failure<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    jillclimb_bigint_builtin::to_biguint64(host, budget, heap, integers, value)?
        .map_err(Failure::Guest)
}
