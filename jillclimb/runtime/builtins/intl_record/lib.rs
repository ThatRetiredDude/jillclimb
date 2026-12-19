//! Ordered Intl result objects and arrays of formatted parts. Reserve the
//! measured capacity first and construct the whole result in one heap batch.

#![no_std]

use core::pin::pin;

use jillclimb_array_like::{ArrayIndex, array_from_list, create_index, list_capacity};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

pub use jillclimb_intl_part::Source;

/// Field values may be established guest values or strings to intern.
#[derive(Clone, Copy, Debug)]
pub enum Data<'a> {
    Value(Value),
    String(&'a str),
    Units(&'a [u16]),
}

impl From<Value> for Data<'_> {
    fn from(value: Value) -> Self {
        Self::Value(value)
    }
}

/// Upper bounds for the additional slots and UTF-16 units needed. UTF-8
/// byte lengths safely bound the corresponding number of UTF-16 units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub slots: usize,
    pub units: usize,
}

impl Size {
    pub const fn array() -> Self {
        Self { slots: 1, units: 0 }
    }

    /// Bound a fresh array of strings, including its indexed data properties.
    pub fn strings<'a, H>(
        host: &H,
        budget: &mut Budget,
        names: impl ExactSizeIterator<Item = &'a str>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let (slots, units) = list_capacity(names.len()).ok_or(Fault::Overflow)?;
        let mut size = Self { slots, units };
        for name in names {
            budget.charge(host, Resource::Fuel, 1)?;
            size = size.add(1, name.len())?;
        }
        Ok(size)
    }

    pub fn record<'a, E, D>(
        &mut self,
        fields: impl IntoIterator<Item = (&'static str, D)>,
    ) -> Result<(), Fault<E>>
    where
        D: Into<Data<'a>>,
    {
        let mut size = self.add(1, 0)?;
        for (name, data) in fields {
            size = size.add(2, name.len())?;
            size = match data.into() {
                Data::Value(_) => size,
                Data::String(text) => size.add(1, text.len())?,
                Data::Units(text) => size.add(1, text.len())?,
            };
        }
        *self = size;
        Ok(())
    }

    pub fn part<E>(
        &mut self,
        kind: &'static str,
        text: Data<'_>,
        field: impl Into<PartField>,
    ) -> Result<(), Fault<E>> {
        let (slots, units) = list_capacity(1).ok_or(Fault::Overflow)?;
        // Size::array already counted the array itself.
        let mut size = self.add(slots.checked_sub(1).ok_or(Fault::Overflow)?, units)?;
        size.record(part_fields(kind, text, field.into()))?;
        *self = size;
        Ok(())
    }

    fn add<E>(self, slots: usize, units: usize) -> Result<Self, Fault<E>> {
        Ok(Self {
            slots: self.slots.checked_add(slots).ok_or(Fault::Overflow)?,
            units: self.units.checked_add(units).ok_or(Fault::Overflow)?,
        })
    }
}

/// An array under construction inside the caller's uncommitted heap batch.
pub struct Parts(ObjectId);

impl Parts {
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self(array_from_list(host, budget, heap, &[])?))
    }

    pub fn push<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        kind: &'static str,
        text: Data<'_>,
        field: impl Into<PartField>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let ObjectKind::Array {
            length,
            writable: true,
        } = heap.kind(self.0)?
        else {
            return Err(Fault::InvalidState);
        };
        let index = ArrayIndex::new(length).ok_or(Fault::Overflow)?;
        let value = record(host, budget, heap, part_fields(kind, text, field.into()))?;
        create_index(host, budget, heap, self.0, index, value)
    }

    pub const fn value(&self) -> Value {
        Value::Object(self.0)
    }
}

/// Optional final property of a formatted part. Separators in a duration
/// or a relative time have no unit. Range parts may carry a source.
#[derive(Clone, Copy, Debug)]
pub enum PartField {
    Source(Option<Source>),
    Unit(Option<&'static str>),
}

impl From<Option<Source>> for PartField {
    fn from(source: Option<Source>) -> Self {
        Self::Source(source)
    }
}

/// Publish a single resolved-options object. Recreate the bounded field
/// iterator after reservation so it need not live across suspension.
/// Both visits must yield the same fields in specification order.
pub async fn publish_record<'a, H, I>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    fields: impl Fn() -> I,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
    I: Iterator<Item = (&'static str, Data<'a>)>,
{
    let mut size = Size::default();
    size.record(fields())?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let value = record(host, budget, &mut batch, fields())?;
    budget.check(host)?;
    batch.commit();
    Ok(value)
}

/// Install fresh, configurable, enumerable, writable data properties in
/// iteration order, bypassing inherited setters.
pub fn record<'a, H, D>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    fields: impl IntoIterator<Item = (&'static str, D)>,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
    D: Into<Data<'a>>,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (name, data) in fields {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        let value = match data.into() {
            Data::Value(value) => value,
            Data::String(text) => Value::String(heap.intern_str(host, budget, text)?),
            Data::Units(text) => Value::String(heap.intern(host, budget, text)?),
        };
        if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(Value::Object(object))
}

fn part_fields<'a>(
    kind: &'static str,
    text: Data<'a>,
    field: PartField,
) -> impl Iterator<Item = (&'static str, Data<'a>)> {
    let fields = [("type", Data::String(kind)), ("value", text)];
    let last = match field {
        PartField::Source(source) => source.map(|v| ("source", Data::String(v.name()))),
        PartField::Unit(unit) => unit.map(|v| ("unit", Data::String(v))),
    };
    fields.into_iter().chain(last)
}

/// Build a fresh array after reserving `Size::strings`. The caller
/// supplies its unpublished heap batch and commits after its final check.
pub fn strings<'a, H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    names: impl ExactSizeIterator<Item = &'a str>,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let list = array_from_list(host, budget, heap, &[])?;
    for (i, name) in names.enumerate() {
        budget.charge(host, Resource::Fuel, 1)?;
        let index = u32::try_from(i)
            .ok()
            .and_then(ArrayIndex::new)
            .ok_or(Fault::Overflow)?;
        let item = heap.intern_str(host, budget, name)?;
        create_index(host, budget, heap, list, index, Value::String(item))?;
    }
    Ok(Value::Object(list))
}
