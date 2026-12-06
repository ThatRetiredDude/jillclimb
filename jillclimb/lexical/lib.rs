//! Resolve decoded constant names against the running instance.
#![no_std]
#![forbid(unsafe_code)]

use bytecode::{Constant, ConstantId, Program, Text};
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use value::StringId;

pub async fn intern_text<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    text: Text,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    let units = program.text(text).ok_or(Fault::InvalidState)?;
    heap.reserve(host, budget, 1, units.len()).await?;
    intern(host, budget, heap, units)
}

pub async fn intern_name<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    name: ConstantId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    let Some(Constant::String(text)) = program.constant(name) else {
        return Err(Fault::InvalidState);
    };
    intern_text(host, budget, heap, program, text).await
}

fn intern<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    units: impl ExactSizeIterator<Item = u16>,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.create_string(host, budget, units.len(), |_, dest, budget| {
        for (slot, unit) in dest.iter_mut().zip(units) {
            budget.charge(host, Resource::Fuel, 1)?;
            *slot = unit;
        }
        Ok(dest.len())
    })
}
