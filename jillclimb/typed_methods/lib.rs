//! Typed array searches and construction from a view's elements.
#![no_std]
#![forbid(unsafe_code)]

use bigint_store::BigIntHost;
use binary::Numeric;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{Call, ErrorKind};
use heap::HeapHost;
use intrinsic::{Role, TypedArrayMethod};
use length::Length;
use policy::{Fault, Resource};
use typed_create::{Creation, Selection, Source, constructor};
use typed_index::Index;
use value::{ObjectId, Value};
use view_access::{Indexed, Views};

/// The default species is consulted by slice and subarray only.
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
    let element = indexed.view.element();
    let Role::Constructor {
        function,
        prototype,
    } = constructor(element).definition().role
    else {
        return Err(Fault::InvalidState.into());
    };
    if method != TypedArrayMethod::Subarray {
        indexed.view.bounds(shape)?;
    }
    let len = Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
    if method == TypedArrayMethod::With {
        let index = state.inputs().integer(call.arg(0))?;
        return with(state, object, len, index, call.arg(1));
    }
    let prototype = state.heap.intrinsic(prototype)?;
    let (length, selection) = if method == TypedArrayMethod::ToReversed {
        (len.get(), Selection::Reverse)
    } else {
        let mut input = state.inputs();
        let first = len.clamped_index(input.integer(call.arg(0))?);
        let end = if matches!(call.arg(1), Value::Undefined) {
            None
        } else {
            Some(len.clamped_index(input.integer(call.arg(1))?))
        };
        input.default_species(object, function)?;
        if method == TypedArrayMethod::Subarray {
            let view = indexed.view.subarray(shape, first, end)?;
            return Ok(Creation::Alias {
                prototype,
                buffer: indexed.backing.object,
                view,
            });
        }
        (
            end.unwrap_or_else(|| len.get()).saturating_sub(first),
            Selection::Raw { first },
        )
    };
    Ok(Creation::Allocate {
        prototype,
        element,
        length,
        source: Source::View(indexed, selection),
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
    let position = if index < 0 {
        len.relative_index(index)
    } else {
        usize::try_from(index).ok()
    };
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
    let (bits, negative) = match actual {
        Numeric::Number(n) => {
            let n = Value::Number(n);
            return Ok(if includes {
                n.same_value_zero(wanted)
            } else {
                n == wanted
            });
        }
        Numeric::BigInt64(n) => (n.cast_unsigned(), n < 0),
        Numeric::BigUint64(n) => (n, false),
    };
    let Value::BigInt(id) = wanted else {
        return Ok(false);
    };
    let integer = state.integers.get(id)?;
    // There is no coercion or modular narrowing of the comparison operand.
    Ok(integer.negative() == negative
        && integer.limbs().len() <= 2
        && state.integers.bits64(id)? == bits)
}
