//! Typed array searches and construction from a view's elements.
#![no_std]

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::Call;
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_typed_create::Creation;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{Indexed, Views};

pub use jillclimb_typed_create::with;

/// Only these methods share the typed array search kernel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Search {
    Includes,
    IndexOf,
    LastIndexOf,
}

impl Search {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        if matches!(method, TypedArrayMethod::Includes) {
            Some(Self::Includes)
        } else if matches!(method, TypedArrayMethod::IndexOf) {
            Some(Self::IndexOf)
        } else if matches!(method, TypedArrayMethod::LastIndexOf) {
            Some(Self::LastIndexOf)
        } else {
            None
        }
    }
}

/// Capture the original length before converting the replacement index.
pub fn replace<H>(
    state: &mut Views<'_, H>,
    indexed: Indexed,
    object: ObjectId,
    call: Call<'_>,
) -> Result<Creation<'static>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let shape = indexed.backing.shape;
    indexed.view.bounds(shape)?;
    let len = Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
    let index = state.inputs().integer(call.arg(0))?;
    with(state, object, len, index, call.arg(1))
}

pub fn search<H>(
    state: &mut Views<'_, H>,
    indexed: Indexed,
    object: ObjectId,
    method: Search,
    call: Call<'_>,
) -> Result<Value, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    indexed.view.bounds(indexed.backing.shape)?;
    let len = Length::new(indexed.view.length(indexed.backing.shape)).ok_or(Fault::Overflow)?;
    let from = if len.get() == 0 {
        0
    } else if method == Search::LastIndexOf && call.args.len() < 2 {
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
    method: Search,
    wanted: Value,
    from: i64,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let includes = method == Search::Includes;
    let missing = if includes {
        Value::Boolean(false)
    } else {
        Value::Number(-1.0)
    };
    let backward = method == Search::LastIndexOf;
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
