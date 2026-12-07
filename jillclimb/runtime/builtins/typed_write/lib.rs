//! Bulk updates of a typed array through a staged backing block.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::{Failure, Inputs};
use jillclimb_buffers::BufferHost;
use jillclimb_call::ErrorKind;
use jillclimb_heap::HeapHost;
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_typed_create::{Selection, Source};
use jillclimb_value::Value;
use jillclimb_view_access::{Indexed, Views};

pub struct Update<'a> {
    target: Indexed,
    start: usize,
    count: usize,
    source: Source<'a>,
    result: Value,
}

impl<'a> Update<'a> {
    /// Write collected values after the last guest callback. Integer-indexed
    /// writes outside the current bounds have no effect.
    pub fn prefix(target: Indexed, values: &'a [Value], result: Value) -> Self {
        let length = target.view.length(target.backing.shape);
        Self {
            target,
            start: 0,
            count: length.min(values.len()),
            source: Source::List(values),
            result,
        }
    }

    pub fn reverse<E>(target: Indexed, result: Value) -> Result<Self, Failure<E>> {
        target.view.bounds(target.backing.shape)?;
        let length = target.view.length(target.backing.shape);
        Ok(Self {
            target,
            start: 0,
            count: if length > 1 { length } else { 0 },
            source: Source::View(target, Selection::Reverse),
            result,
        })
    }

    /// Indices were clamped before the last guest call. Recheck bounds
    /// against a fresh witness and clip to the longest surviving prefix.
    pub fn edit<E>(
        target: Indexed,
        result: Value,
        operation: Edit,
        length: Length,
        first: usize,
        end: usize,
    ) -> Result<Self, Failure<E>> {
        let shape = target.backing.shape;
        let current = target.view.length(shape);
        let (start, count, source) = match operation {
            Edit::Fill(value) => {
                target.view.bounds(shape)?;
                let count = end.min(current).saturating_sub(first);
                (first, count, Source::Fill(value))
            }
            Edit::CopyTo(start) => {
                let count = end
                    .saturating_sub(first)
                    .min(length.get().saturating_sub(start));
                // copyWithin skips the second bounds check when the
                // original copy is empty, even on a newly detached buffer.
                if count != 0 {
                    target.view.bounds(shape)?;
                }
                let count = count.min(current.saturating_sub(first.max(start)));
                (start, count, Source::View(target, Selection::Raw { first }))
            }
        };
        Ok(Self {
            target,
            start,
            count,
            source,
            result,
        })
    }

    /// Typed sources bypass their public length and integer properties.
    /// Reading the original block into the staged update handles overlap.
    pub fn set<E>(target: Indexed, start: usize, source: Indexed) -> Result<Self, Failure<E>> {
        target.view.bounds(target.backing.shape)?;
        source.view.bounds(source.backing.shape)?;
        let length = target.view.length(target.backing.shape);
        let count = source.view.length(source.backing.shape);
        if start.checked_add(count).is_none_or(|end| end > length) {
            return Err(Failure::Guest(ErrorKind::Range));
        }
        if source.view.element().is_bigint() != target.view.element().is_bigint() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(Self {
            target,
            start,
            count,
            source: Source::View(source, Selection::Raw { first: 0 }),
            result: Value::Undefined,
        })
    }

    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if self.target.backing.shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        if self.count == 0 {
            return Ok(self.result);
        }
        let host = state.host;
        let target = self.target;
        let element = target.view.element();
        let first = target
            .view
            .index(target.backing.shape, self.start)
            .ok_or(Fault::InvalidState)?
            .start;
        let count = self
            .count
            .checked_mul(element.size())
            .ok_or(Fault::Overflow)?;
        let end = first.checked_add(count).ok_or(Fault::Overflow)?;
        let error = pin!(state.buffers.update(
            host,
            state.budget,
            target.backing.id,
            |buffers, bytes, budget| {
                let dest = bytes.get_mut(first..end).ok_or(Fault::Capacity)?;
                let mut input = Inputs {
                    host,
                    budget,
                    heap: state.heap,
                    buffers,
                };
                match self
                    .source
                    .initialize(&mut input, state.integers, element, dest)
                {
                    Ok(()) => Ok(None),
                    Err(Failure::Guest(error)) => Ok(Some(error)),
                    Err(Failure::Fault(fault)) => Err(fault),
                }
            }
        ))
        .await?;
        if let Some(error) = error {
            return Err(Failure::Guest(error));
        }
        Ok(self.result)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Edit {
    Fill(Numeric),
    CopyTo(usize),
}
