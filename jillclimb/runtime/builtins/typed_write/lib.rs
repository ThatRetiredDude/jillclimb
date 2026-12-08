//! Bulk updates of isolated and externally shared typed arrays.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_buffers::BufferHost;
use jillclimb_call::ErrorKind;
use jillclimb_heap::HeapHost;
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_value::Value;
use jillclimb_view_access::{Indexed, Views, numeric};

pub struct Update<'a> {
    target: Indexed,
    start: usize,
    count: usize,
    operation: Operation<'a>,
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
            operation: Operation::Write(Values::List(values)),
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
            operation: Operation::Reverse,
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
        let (start, count, operation) = match operation {
            Edit::Fill(value) => {
                target.view.bounds(shape)?;
                let count = end.min(current).saturating_sub(first);
                (first, count, Operation::Write(Values::Fill(value)))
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
                (
                    start,
                    count,
                    Operation::Copy(target, first, Overlap::Within),
                )
            }
        };
        Ok(Self {
            target,
            start,
            count,
            operation,
            result,
        })
    }

    /// Typed sources bypass their public length and integer properties.
    /// A shared source and target can alias even with distinct identities.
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
            operation: Operation::Copy(source, 0, Overlap::Clone),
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
        let id = target.backing.id;
        let span = Span::elements(
            id,
            target.view,
            target.backing.shape,
            self.start,
            self.count,
        )?;
        match self.operation {
            Operation::Copy(from, first, overlap) => {
                let input = Span::elements(
                    from.backing.id,
                    from.view,
                    from.backing.shape,
                    first,
                    self.count,
                )?;
                pin!(span.copy_from(host, state.budget, state.buffers, input, overlap)).await?;
            }
            Operation::Reverse => {
                pin!(
                    span.edit(host, state.budget, state.buffers, |writes, budget| {
                        writes.reverse(budget)
                    })
                )
                .await?;
            }
            Operation::Write(values) => {
                let error = pin!(
                    span.edit(host, state.budget, state.buffers, |writes, budget| {
                        budget.charge(host, Resource::Fuel, self.count)?;
                        for index in 0..self.count {
                            let value = match values {
                                Values::Fill(n) => n,
                                Values::List(items) => {
                                    let item = *items.get(index).ok_or(Fault::InvalidState)?;
                                    match numeric(
                                        host,
                                        budget,
                                        state.heap,
                                        state.integers,
                                        element,
                                        item,
                                    ) {
                                        Ok(n) => n,
                                        Err(Failure::Guest(error)) => return Ok(Some(error)),
                                        Err(Failure::Fault(fault)) => return Err(fault),
                                    }
                                }
                            };
                            writes.set(budget, index, value)?;
                        }
                        Ok(None)
                    })
                )
                .await?;
                if let Some(error) = error {
                    return Err(Failure::Guest(error));
                }
            }
        }
        Ok(self.result)
    }
}

enum Operation<'a> {
    Reverse,
    Copy(Indexed, usize, Overlap),
    Write(Values<'a>),
}

#[derive(Clone, Copy)]
enum Values<'a> {
    Fill(Numeric),
    List(&'a [Value]),
}

#[derive(Clone, Copy, Debug)]
pub enum Edit {
    Fill(Numeric),
    CopyTo(usize),
}
