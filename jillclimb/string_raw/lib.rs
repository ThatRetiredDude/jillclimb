//! String.raw reads each literal once and only converts substitutions it uses.

#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::Get;
use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, to_number};
use heap::{Heap, HeapHost};
use heap_storage::Storage;
use length::Length;
use policy::{Budget, Fault, Reservation, Resource};
use value::Value;

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// No part of the result enters the heap until every read and conversion
/// succeeds. The live memory guard outlasts both buffers during replacement.
struct Output<'a, H: HeapHost> {
    units: Storage<H::StringUnits>,
    length: usize,
    memory: Reservation<'a>,
}

impl<H: HeapHost> Output<'_, H> {
    async fn append(&mut self, host: &H, text: &[u16]) -> Result<(), Fault<H::Error>> {
        if text.is_empty() {
            return Ok(());
        }
        let end = self.length.checked_add(text.len()).ok_or(Fault::Overflow)?;
        let old = self.units.capacity();
        if old < end {
            let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
            let capacity = self.memory.growth::<u16, _>(old, end, bound)?;
            let buffer = pin!(
                self.memory
                    .extend_storage(host, capacity, || host.string_units(capacity))
            )
            .await?;
            let mut fresh = Storage::accepted(buffer, capacity);
            let previous = self
                .units
                .read()?
                .get(..self.length)
                .ok_or(Fault::Capacity)?;
            heap::copy(host, &mut self.memory, previous, fresh.write()?)?;
            self.units = fresh;
            let released = old.checked_mul(size_of::<u16>()).ok_or(Fault::Overflow)?;
            self.memory.shrink(released)?;
        }
        let tail = self
            .units
            .write()?
            .get_mut(self.length..end)
            .ok_or(Fault::Capacity)?;
        heap::copy(host, &mut self.memory, text, tail)?;
        self.length = end;
        Ok(())
    }

    async fn finish(
        &mut self,
        host: &H,
        heap: &mut Heap<H>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let text = self
            .units
            .read()?
            .get(..self.length)
            .ok_or(Fault::Capacity)?;
        pin!(heap.reserve(host, &mut self.memory, 1, self.length)).await?;
        let id = heap.intern(host, &mut self.memory, text)?;
        Ok(BuiltinStep::Return(Value::String(id)))
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Some((&template, substitutions)) = call.args.split_first() else {
        return Ok(TYPE);
    };
    if call.new_target.is_some() || matches!(template, Value::Undefined | Value::Null) {
        return Ok(TYPE);
    }
    let raw = pin!(get(host, budget, heap, template, &b"raw".map(u16::from))).await?;
    if matches!(raw, Value::Undefined | Value::Null) {
        return Ok(TYPE);
    }
    let length = pin!(get(host, budget, heap, raw, &b"length".map(u16::from))).await?;
    let Some(length) = to_number(host, budget, heap, length)? else {
        return Ok(TYPE);
    };
    let count = Length::from_number(length).get();
    let mut output = Output::<H> {
        units: Storage::empty(),
        length: 0,
        memory: budget.reserve(host, Resource::MemoryBytes, 0)?,
    };
    for index in 0..count {
        let mut buffer = [0; 20];
        let key = heap::index_units(index, &mut buffer).ok_or(Fault::Overflow)?;
        let literal = pin!(get(host, &mut output.memory, heap, raw, key)).await?;
        let next = index.checked_add(1).ok_or(Fault::Overflow)?;
        let substitution = if next < count {
            substitutions.get(index).copied()
        } else {
            None
        };
        for value in core::iter::once(literal).chain(substitution) {
            output.memory.charge(host, Resource::Fuel, 1)?;
            let Some(text) = Text::new(value)? else {
                return Ok(TYPE);
            };
            pin!(output.append(host, text.units(heap.strings()?)?)).await?;
        }
    }
    pin!(output.finish(host, heap)).await
}

async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    name: &[u16],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    // A data descriptor cannot observe a temporary primitive wrapper.
    // Read decimal names directly, including uninterned virtual indices.
    let get = pin!(access::named_v(host, budget, heap, receiver, name)).await?;
    match get.ok_or(Fault::InvalidState)? {
        Get::Value(value) => Ok(value),
        // TODO(anp) keep the wrapper identity and enter guest getter frames.
        Get::Getter(_) => Err(Fault::Unsupported),
    }
}
