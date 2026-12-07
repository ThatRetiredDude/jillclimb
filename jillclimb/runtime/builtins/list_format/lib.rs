//! ECMA-402 list output. Measure first, then construct a string or
//! a fresh array of parts in unpublished heap storage.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intl_record::{Data, Parts, Size};
use jillclimb_list_style::Format;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{StringId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Text,
    Parts,
}

struct List<'a> {
    format: Format,
    items: &'a [Value],
    ending: Option<&'static str>,
}

impl List<'_> {
    /// The bundled patterns have at most one literal between elements.
    /// Empty strings remain elements, even next to two literals.
    fn visit<E>(&self, mut emit: impl FnMut(Part) -> Result<(), Fault<E>>) -> Result<(), Fault<E>> {
        for (index, item) in self.items.iter().enumerate() {
            let Value::String(id) = *item else {
                return Err(Fault::InvalidState);
            };
            let literal = if index == self.items.len().saturating_sub(1) {
                self.ending
            } else {
                self.format.separator(self.items.len(), index)
            };
            if let Some(separator) = literal {
                emit(Part::Literal(separator))?;
            }
            emit(Part::Element(id))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Part {
    Element(StringId),
    Literal(&'static str),
}

impl Part {
    const fn fields(self) -> (&'static str, Data<'static>) {
        match self {
            Self::Element(id) => ("element", Data::Value(Value::String(id))),
            Self::Literal(text) => ("literal", Data::String(text)),
        }
    }
}

/// Render a finished string list in its native register window.
pub async fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    format: Format,
    output: Output,
    items: &[Value],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let ending = if let Some(Value::String(last)) = items.last() {
        format.ending(items.len(), heap.string(*last)?)
    } else {
        None
    };
    let list = List {
        format,
        items,
        ending,
    };
    let mut size = match output {
        Output::Text => Size { slots: 1, units: 0 },
        Output::Parts => Size::array(),
    };
    list.visit(|part| {
        budget.charge(host, Resource::Fuel, 1)?;
        let len = match part {
            Part::Element(id) => heap.string(id)?.len(),
            Part::Literal(text) => text.encode_utf16().count(),
        };
        match output {
            Output::Text => size.units = size.units.checked_add(len).ok_or(Fault::Overflow)?,
            Output::Parts => {
                let (kind, data) = part.fields();
                size.part(kind, data, None)?;
            }
        }
        Ok(())
    })?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    if matches!(output, Output::Parts) {
        let mut batch = heap.batch();
        let parts = Parts::new(host, budget, &mut batch)?;
        list.visit(|part| {
            let (kind, data) = part.fields();
            parts.push(host, budget, &mut batch, kind, data, None)
        })?;
        budget.check(host)?;
        batch.commit();
        return Ok(parts.value());
    }
    let id = heap.create_string(host, budget, size.units, |strings, dest, budget| {
        let mut units = dest.iter_mut();
        list.visit(|part| {
            budget.charge(host, Resource::Fuel, 1)?;
            let mut push = |unit| {
                budget.charge(host, Resource::Fuel, 1)?;
                *units.next().ok_or(Fault::Capacity)? = unit;
                Ok(())
            };
            match part {
                Part::Element(id) => {
                    for &unit in strings.get(id).ok_or(Fault::InvalidState)? {
                        push(unit)?;
                    }
                }
                Part::Literal(text) => {
                    for unit in text.encode_utf16() {
                        push(unit)?;
                    }
                }
            }
            Ok(())
        })?;
        if units.len() != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(size.units)
    })?;
    Ok(Value::String(id))
}

/// Create the resolved fields in the specified order. List formatting has
/// no relevant Unicode extension keys.
pub async fn resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    format: Format,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let fields = [
        ("locale", Data::String(format.locale().name())),
        ("type", Data::String(format.kind().name())),
        ("style", Data::String(format.style().name())),
    ];
    let mut size = Size::default();
    size.record(fields)?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    let mut batch = heap.batch();
    let value = jillclimb_intl_record::record(host, budget, &mut batch, fields)?;
    budget.check(host)?;
    batch.commit();
    Ok(value)
}
