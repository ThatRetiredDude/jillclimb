//! Bulk updates of isolated and externally shared typed arrays.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffer_span::{Overlap, Span, Within};
use jillclimb_buffers::BufferHost;
use jillclimb_call::ErrorKind;
use jillclimb_heap::HeapHost;
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{Indexed, PendingElement, Views, encode};

/// Identity of a typed array whose backing admitted mutation before
/// operand conversion or comparator callbacks. Bounds must be read again.
#[derive(Clone, Copy, Debug)]
pub struct Target(PendingElement);

impl Target {
    pub fn new<H>(
        state: &mut Views<'_, H>,
        object: ObjectId,
    ) -> Result<Option<(Self, Indexed)>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let indexed = state.indexed(object)?;
        if indexed.backing.shape.is_immutable() {
            return Ok(None);
        }
        let pending = PendingElement::new(state, object, indexed.view.element())?;
        Ok(Some((Self(pending), indexed)))
    }

    pub fn id<H>(self, state: &Views<'_, H>) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        self.0.enter(state)
    }
}

struct Plan<'a> {
    target: Indexed,
    start: usize,
    count: usize,
    operation: Operation<'a>,
    result: Value,
}

impl<'a> Plan<'a> {
    /// Write collected values after the last guest callback. Integer-indexed
    /// writes outside the current bounds have no effect.
    fn prefix<H>(
        state: &Views<'_, H>,
        receiver: Target,
        values: &'a [Value],
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = receiver.id(state)?;
        let target = state.indexed(object)?;
        let length = target.view.length(target.backing.shape);
        Ok(Self {
            target,
            start: 0,
            count: length.min(values.len()),
            operation: Operation::Write(Values::List(values)),
            result: Value::Object(object),
        })
    }

    fn reverse<H>(state: &Views<'_, H>, receiver: Target) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = receiver.id(state)?;
        let target = state.indexed(object)?;
        let result = Value::Object(object);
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
    fn edit<H>(
        state: &Views<'_, H>,
        receiver: Target,
        operation: Edit,
        length: Length,
        first: usize,
        end: usize,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = receiver.id(state)?;
        let target = state.indexed(object)?;
        let result = Value::Object(object);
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
                (start, count, Operation::Within(first))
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
    fn set<H>(
        state: &Views<'_, H>,
        receiver: Target,
        start: usize,
        source: ObjectId,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = receiver.id(state)?;
        let target = state.indexed(object)?;
        let source = state.indexed(source)?;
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
            operation: Operation::Set(source),
            result: Value::Undefined,
        })
    }
}

/// Only operands may escape. Resolve current bounds and write under one
/// borrow so a prepared span cannot outlive its backing or change owners.
pub enum Update<'a> {
    Prefix(Target, &'a [Value]),
    Reverse(Target),
    Edit(Target, Edit, Length, usize, usize),
    Set(Target, usize, ObjectId),
}

impl Update<'_> {
    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let plan = match self {
            Self::Prefix(target, values) => Plan::prefix(state, target, values)?,
            Self::Reverse(target) => Plan::reverse(state, target)?,
            Self::Edit(target, edit, length, first, end) => {
                Plan::edit(state, target, edit, length, first, end)?
            }
            Self::Set(target, offset, source) => Plan::set(state, target, offset, source)?,
        };
        if plan.target.backing.shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        if plan.count == 0 {
            return Ok(plan.result);
        }
        let host = state.host;
        let target = plan.target;
        let id = target.backing.id;
        let span = || {
            Span::elements(
                id,
                target.view,
                target.backing.shape,
                plan.start,
                plan.count,
            )
        };
        match plan.operation {
            Operation::Within(first) => {
                let copy = Within::new(
                    id,
                    target.view,
                    target.backing.shape,
                    plan.start,
                    first,
                    plan.count,
                )?;
                pin!(copy.copy(host, state.budget, state.buffers)).await?;
            }
            Operation::Set(from) => {
                let span = span()?;
                let input = Span::elements(
                    from.backing.id,
                    from.view,
                    from.backing.shape,
                    0,
                    plan.count,
                )?;
                pin!(span.copy_from(host, state.budget, state.buffers, input, Overlap::Clone))
                    .await?;
            }
            Operation::Reverse => {
                let span = span()?;
                pin!(span.reverse(host, state.budget, state.buffers)).await?;
            }
            Operation::Write(Values::Fill(value)) => {
                pin!(span()?.fill(host, state.budget, state.buffers, value)).await?;
            }
            Operation::Write(Values::List(items)) => {
                let error = pin!(span()?.assign(
                    host,
                    state.budget,
                    state.buffers,
                    |budget, index, slot| {
                        let item = *items.get(index).ok_or(Fault::InvalidState)?;
                        match encode(host, budget, state.heap, state.integers, slot, item) {
                            Ok(()) => Ok(Ok(())),
                            Err(Failure::Guest(error)) => Ok(Err(error)),
                            Err(Failure::Fault(fault)) => Err(fault),
                        }
                    }
                ))
                .await?;
                if let Some(error) = error {
                    return Err(Failure::Guest(error));
                }
            }
        }
        Ok(plan.result)
    }
}

enum Operation<'a> {
    Reverse,
    Within(usize),
    Set(Indexed),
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
