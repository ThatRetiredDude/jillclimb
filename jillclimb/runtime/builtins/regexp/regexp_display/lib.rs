//! Render regular expression text into one reserved guest string.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Strings};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// An immutable source handle or small value can survive a flags callback
/// that changes the original matcher. No heap view crosses a suspension.
#[derive(Clone, Copy, Debug)]
pub enum Part {
    Primitive(Value),
    Source(Option<StringId>),
    Letters([u8; 8], u8),
    Escape(StringId),
    Slash,
}

pub fn original<H>(heap: &Heap<H>, id: ObjectId) -> Result<Option<Part>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::RegExp { source, .. } = heap.kind(id)? {
        Ok(Some(Part::Source(Some(source))))
    } else if id == heap.intrinsic(Intrinsic::RegExpPrototype)? {
        Ok(Some(Part::Source(None)))
    } else {
        Ok(None)
    }
}

pub async fn source<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = receiver else {
        return Ok(TYPE_ERROR);
    };
    let Some(part) = original(heap, id)? else {
        return Ok(TYPE_ERROR);
    };
    pin!(create(host, budget, heap, &[part])).await
}

pub async fn escape<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::String(id) = input else {
        let detail = Diagnostic::Type("RegExp.escape: expected a string");
        let error = pin!(detail.create(host, budget, heap)).await?;
        return Ok(BuiltinStep::Throw(Value::Object(error)));
    };
    pin!(create(host, budget, heap, &[Part::Escape(id)])).await
}

pub async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    parts: &[Part],
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut len = 0usize;
    render(heap.strings()?, parts, |units| {
        len = len.checked_add(units.len()).ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::Fuel, units.len())
    })?;
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let id = heap.create_exact_string(host, budget, len, |strings, out, budget| {
        render(strings, parts, |units| out.copy(host, budget, units))
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}

fn render<E>(
    strings: Strings<'_>,
    parts: &[Part],
    mut emit: impl FnMut(&[u16]) -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    for &part in parts {
        match part {
            Part::Primitive(value) => {
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                emit(text.units(strings)?)?;
            }
            Part::Source(id) => {
                let units = if let Some(id) = id {
                    strings.get(id).ok_or(Fault::InvalidState)?
                } else {
                    &[]
                };
                for piece in jillclimb_regexp_escape::source(units) {
                    emit(piece.as_ref())?;
                }
            }
            Part::Escape(id) => {
                let units = strings.get(id).ok_or(Fault::InvalidState)?;
                for piece in jillclimb_regexp_escape::escape(units) {
                    emit(piece.as_ref())?;
                }
            }
            Part::Letters(letters, count) => {
                let units = letters.map(u16::from);
                emit(units.get(..usize::from(count)).ok_or(Fault::InvalidState)?)?;
            }
            Part::Slash => emit(&[0x2f])?,
        }
    }
    Ok(())
}
