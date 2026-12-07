//! Typed array searches and construction from a view's elements.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::{Role, TypedArrayMethod};
use jillclimb_length::{Length, absolute_index};
use jillclimb_policy::{Fault, Resource};
use jillclimb_typed_create::{Creation, Selection, Source, constructor};
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{Indexed, Views};

/// Copying methods that always use the same intrinsic element type.
pub fn copy<H>(
    state: &mut Views<'_, H>,
    indexed: Indexed,
    object: ObjectId,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<Creation<'static>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let shape = indexed.backing.shape;
    indexed.view.bounds(shape)?;
    let len = Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
    if method == TypedArrayMethod::With {
        let index = state.inputs().integer(call.arg(0))?;
        return with(state, object, len, index, call.arg(1));
    }
    if method != TypedArrayMethod::ToReversed {
        return Err(Fault::InvalidState.into());
    }
    let element = indexed.view.element();
    let Role::Constructor { prototype, .. } = constructor(element).definition().role else {
        return Err(Fault::InvalidState.into());
    };
    Ok(Creation::Allocate {
        prototype: state.heap.intrinsic(prototype)?,
        element,
        length: len.get(),
        source: Source::View(indexed, Selection::Reverse),
    })
}

/// The index is relative to the captured length. Validity is decided
/// after both conversions using the current length.
pub fn with<H>(
    state: &mut Views<'_, H>,
    object: ObjectId,
    len: Length,
    index: i64,
    value: Value,
) -> Result<Creation<'static>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let indexed = state.indexed(object)?;
    let element = indexed.view.element();
    let value = state.numeric(element, value)?;
    let position = absolute_index(index, len.get());
    let Some(index) = position.filter(|&i| indexed.range(Index::At(i)).is_some()) else {
        return Err(Failure::Guest(ErrorKind::Range));
    };
    let Role::Constructor { prototype, .. } = constructor(element).definition().role else {
        return Err(Fault::InvalidState.into());
    };
    Ok(Creation::Allocate {
        prototype: state.heap.intrinsic(prototype)?,
        element,
        length: len.get(),
        source: Source::View(indexed, Selection::With { index, value }),
    })
}

pub fn search<H>(
    state: &mut Views<'_, H>,
    indexed: Indexed,
    object: ObjectId,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<Value, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    indexed.view.bounds(indexed.backing.shape)?;
    let len = Length::new(indexed.view.length(indexed.backing.shape)).ok_or(Fault::Overflow)?;
    let from = if len.get() == 0 {
        0
    } else if method == TypedArrayMethod::LastIndexOf && call.args.len() < 2 {
        i64::MAX
    } else {
        state.inputs().integer(call.arg(1))?
    };
    Ok(search_from(state, object, len, method, call.arg(0), from)?)
}

/// The argument conversion can invalidate elements. Only includes
/// reads missing positions as undefined.
pub fn search_from<H>(
    state: &mut Views<'_, H>,
    object: ObjectId,
    len: Length,
    method: TypedArrayMethod,
    wanted: Value,
    from: i64,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let includes = method == TypedArrayMethod::Includes;
    let missing = if includes {
        Value::Boolean(false)
    } else {
        Value::Number(-1.0)
    };
    let backward = method == TypedArrayMethod::LastIndexOf;
    let mut position = if backward {
        len.last_index(from)
    } else {
        Some(len.clamped_index(from))
    };
    while let Some(index) = position {
        if index >= len.get() {
            break;
        }
        state.budget.charge(state.host, Resource::Fuel, 1)?;
        let matches = match state.read(object, Index::At(index))? {
            Some(item) => equal(state, item, wanted, includes)?,
            None => includes && matches!(wanted, Value::Undefined),
        };
        if matches {
            if includes {
                return Ok(Value::Boolean(true));
            }
            return Ok(Value::Number(
                Length::new(index).ok_or(Fault::Overflow)?.number(),
            ));
        }
        position = if backward {
            index.checked_sub(1)
        } else {
            index.checked_add(1)
        };
    }
    Ok(missing)
}

fn equal<H>(
    state: &Views<'_, H>,
    actual: Numeric,
    wanted: Value,
    includes: bool,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    if let Numeric::Number(n) = actual {
        let n = Value::Number(n);
        return Ok(if includes {
            n.same_value_zero(wanted)
        } else {
            n == wanted
        });
    }
    state.same_value(actual, wanted)
}
