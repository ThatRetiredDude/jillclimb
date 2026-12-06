//! Bulk updates of a typed array through a staged backing block.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use buffer_builtin::{Failure, Inputs};
use buffers::BufferHost;
use call::{Call, ErrorKind};
use heap::{HeapHost, ObjectKind};
use intrinsic::{Intrinsic, TypedArrayMethod};
use length::Length;
use policy::Fault;
use typed_create::{Selection, Source};
use value::Value;
use view_access::{Indexed, Views};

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

    pub fn prepare<H>(
        state: &mut Views<'_, H>,
        target: Indexed,
        method: TypedArrayMethod,
        call: Call<'_>,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if method == TypedArrayMethod::Set {
            return Self::set(state, target, call);
        }
        let shape = target.backing.shape;
        target.view.bounds(shape)?;
        let len = Length::new(target.view.length(shape)).ok_or(Fault::Overflow)?;
        let (start, count, source) = if method == TypedArrayMethod::Reverse {
            let count = if len.get() > 1 { len.get() } else { 0 };
            (0, count, Source::View(target, Selection::Reverse))
        } else {
            let (dest, fill) = if method == TypedArrayMethod::Fill {
                let numeric = state.numeric(target.view.element(), call.arg(0))?;
                (0, Some(numeric))
            } else if method == TypedArrayMethod::CopyWithin {
                let dest = len.clamped_index(state.inputs().integer(call.arg(0))?);
                (dest, None)
            } else {
                return Err(Fault::InvalidState.into());
            };
            let first = len.clamped_index(state.inputs().integer(call.arg(1))?);
            let end = if matches!(call.arg(2), Value::Undefined) {
                len.get()
            } else {
                len.clamped_index(state.inputs().integer(call.arg(2))?)
            };
            let count = end.saturating_sub(first);
            if let Some(value) = fill {
                (first, count, Source::Fill(value))
            } else {
                let count = count.min(len.get().saturating_sub(dest));
                (dest, count, Source::View(target, Selection::Raw { first }))
            }
        };
        Ok(Self {
            target,
            start,
            count,
            source,
            result: call.receiver,
        })
    }

    fn set<H>(
        state: &mut Views<'_, H>,
        target: Indexed,
        call: Call<'_>,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Negative offsets throw before validating either buffer. Positive
        // infinity fails only after reading and converting the source length.
        let offset = state.inputs().integer(call.arg(1))?;
        let start = usize::try_from(offset).map_err(|_| Failure::Guest(ErrorKind::Range))?;
        target.view.bounds(target.backing.shape)?;
        let length = target.view.length(target.backing.shape);
        let (count, source) = source(state, call.arg(0))?;
        if start > length || count > length.saturating_sub(start) {
            return Err(Failure::Guest(ErrorKind::Range));
        }
        if let Source::View(indexed, _) = source
            && indexed.view.element().is_bigint() != target.view.element().is_bigint()
        {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(Self {
            target,
            start,
            count,
            source,
            result: Value::Undefined,
        })
    }

    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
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
                // A guest exception on an array-like source leaves the successfully
                // written prefix visible. Terminal faults discard the entire stage.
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

/// For inert primitive receivers, a String has its own length and unit
/// indices. All other wrappers inherit these keys from their prototypes.
fn source<H>(
    state: &mut Views<'_, H>,
    value: Value,
) -> Result<(usize, Source<'static>), Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let object = match value {
        Value::Object(object) => {
            if matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. }) {
                let indexed = state.indexed(object)?;
                indexed.view.bounds(indexed.backing.shape)?;
                let count = indexed.view.length(indexed.backing.shape);
                return Ok((count, Source::View(indexed, Selection::Raw { first: 0 })));
            }
            object
        }
        Value::Undefined | Value::Null => return Err(Failure::Guest(ErrorKind::Type)),
        Value::String(id) => return Ok((state.heap.string(id)?.len(), Source::Text(id))),
        Value::Number(_) => state.heap.intrinsic(Intrinsic::NumberPrototype)?,
        Value::Boolean(_) => state.heap.intrinsic(Intrinsic::BooleanPrototype)?,
        Value::Symbol(_) => state.heap.intrinsic(Intrinsic::SymbolPrototype)?,
        Value::BigInt(_) => state.heap.intrinsic(Intrinsic::BigIntPrototype)?,
    };
    let mut input = state.inputs();
    let value = input.property(object, &b"length".map(u16::from))?;
    let count = Length::from_number(input.number(value)?).get();
    Ok((count, Source::Object(object)))
}
