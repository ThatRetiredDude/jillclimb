//! Ordered Intl result objects and arrays of formatted parts. Reserve the
//! measured capacity first and construct the whole result in one heap batch.

#![forbid(unsafe_code)]
#![no_std]

use array_like::{array_from_list, list_capacity};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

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
        source: Option<Source>,
    ) -> Result<(), Fault<E>> {
        let (slots, units) = list_capacity(1).ok_or(Fault::Overflow)?;
        // Size::array already counted the array itself.
        let mut size = self.add(slots.checked_sub(1).ok_or(Fault::Overflow)?, units)?;
        size.record(part_fields(kind, text, source))?;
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
        source: Option<Source>,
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
        if length == u32::MAX {
            return Err(Fault::Overflow);
        }
        let value = record(host, budget, heap, part_fields(kind, text, source))?;
        let key = PropertyKey::String(heap.intern_index(host, budget, length)?);
        if !heap.define(host, budget, self.0, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub const fn value(&self) -> Value {
        Value::Object(self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Start,
    End,
    Shared,
}

impl Source {
    const fn name(self) -> &'static str {
        match self {
            Self::Start => "startRange",
            Self::End => "endRange",
            Self::Shared => "shared",
        }
    }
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
    source: Option<Source>,
) -> impl Iterator<Item = (&'static str, Data<'a>)> {
    let fields = [("type", Data::String(kind)), ("value", text)];
    fields
        .into_iter()
        .chain(source.map(|source| ("source", Data::String(source.name()))))
}
