//! Array iterators backed by a typed array and a live buffer witness.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_iterator::Item;
use bigint_store::BigIntHost;
use binary::Numeric;
use buffers::BufferHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, TypedArrayMethod};
use length::Length;
use policy::{Budget, Fault, Resource};
use typed_index::Index;
use value::{ObjectId, Value};
use view_access::Views;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Cursor {
    iterator: ObjectId,
    source: ObjectId,
    index: usize,
    kind: ObjectKind,
}

impl Cursor {
    fn get<H>(heap: &Heap<H>, receiver: Value) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Value::Object(iterator) = receiver else {
            return Ok(None);
        };
        let kind = heap.kind(iterator)?;
        if let ObjectKind::ArrayIterator {
            array: Some(source),
            index,
            ..
        } = kind
            && matches!(heap.kind(source)?, ObjectKind::TypedArray { .. })
        {
            return Ok(Some(Self {
                iterator,
                source,
                index,
                kind,
            }));
        }
        Ok(None)
    }
}

enum Element {
    Immediate(Value),
    Integer { bits: u64, signed: bool },
}

/// Only iterators retaining a typed array need a buffer witness.
pub fn handles_next<H>(heap: &Heap<H>, receiver: Value) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(Cursor::get(heap, receiver)?.is_some())
}

/// Typed methods check the receiver and its bounds before creating an
/// ordinary array iterator. Generic Array methods defer bounds checks.
pub async fn create<H>(
    views: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge(views.host, Resource::Fuel, 1)?;
    let Value::Object(source) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if call.new_target.is_some()
        || !matches!(views.heap.kind(source)?, ObjectKind::TypedArray { .. })
        || length(views, source)?.is_none()
    {
        return Ok(TYPE_ERROR);
    }
    let method = if method == TypedArrayMethod::Keys {
        ArrayMethod::Keys
    } else if method == TypedArrayMethod::Values {
        ArrayMethod::Values
    } else if method == TypedArrayMethod::Entries {
        ArrayMethod::Entries
    } else {
        return Err(Fault::InvalidState);
    };
    let step = pin!(array_iterator::begin(
        views.host,
        views.budget,
        views.heap,
        method,
        call
    ))
    .await?;
    let CallStep::Complete(done) = step else {
        return Err(Fault::InvalidState);
    };
    Ok(done)
}

/// Handle a live typed source regardless of how its iterator was
/// created. Other receivers and exhausted iterators use ordinary next.
pub async fn next<H>(
    views: &mut Views<'_, H>,
    call: Call<'_>,
) -> Result<Option<BuiltinStep>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = views.host;
    views.budget.check(host)?;
    let Some(Cursor {
        iterator,
        source,
        index,
        kind: mut advanced,
    }) = Cursor::get(views.heap, call.receiver)?
    else {
        return Ok(None);
    };
    views.budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(Some(TYPE_ERROR));
    }
    let Some(length) = length(views, source)? else {
        return Ok(Some(TYPE_ERROR));
    };
    let position = Length::new(index).ok_or(Fault::InvalidState)?;
    let item = Item::advance(&mut advanced, position, length)?;
    let value = if let Some(index) = item.element() {
        views.budget.charge(host, Resource::Fuel, 1)?;
        let raw = views
            .read(source, Index::At(index))?
            .ok_or(Fault::InvalidState)?;
        match raw {
            Numeric::Number(x) => Element::Immediate(Value::Number(x)),
            Numeric::BigInt64(bits) => Element::Integer {
                bits: bits.cast_unsigned(),
                signed: true,
            },
            Numeric::BigUint64(bits) => Element::Integer {
                bits,
                signed: false,
            },
        }
    } else {
        Element::Immediate(Value::Undefined)
    };

    // No guest calls occur between the current buffer witness and the
    // read. Storage requests can now suspend without exposing any change.
    pin!(item.reserve(host, views.budget, views.heap)).await?;
    let mut batch = views.heap.batch();
    let dest = &mut batch;
    let stage = move |budget: &mut Budget, value| {
        let batch = dest;
        let result = item.create(host, budget, batch, value)?;
        let publish = batch.prepare_kind(host, budget, iterator, advanced)?;
        Ok((result, publish))
    };
    let (result, publish) = match value {
        Element::Immediate(value) => stage(views.budget, value)?,
        Element::Integer { bits, signed } => {
            pin!(views.integers.intern64_with(
                host,
                views.budget,
                bits,
                signed,
                |budget, id| stage(budget, Value::BigInt(id)),
            ))
            .await?
        }
    };
    publish();
    Ok(Some(BuiltinStep::Return(Value::Object(result))))
}

fn length<H>(views: &Views<'_, H>, source: ObjectId) -> Result<Option<Length>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let indexed = views.indexed(source)?;
    let Ok(bounds) = indexed.view.bounds(indexed.backing.shape) else {
        return Ok(None);
    };
    let size = indexed.view.element().size();
    let n = bounds.len().checked_div(size).ok_or(Fault::InvalidState)?;
    Ok(Some(Length::new(n).ok_or(Fault::Overflow)?))
}
