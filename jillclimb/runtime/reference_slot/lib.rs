//! Resolved name references in a guest frame's verified private registers.
//!
//! The two halves use disjoint value kinds. An overlapping pair or
//! enumeration cursor cannot replace one half with another valid half.
//! The caller supplies the exact window of the verified instruction.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_binary::to_uint32;
use jillclimb_bytecode::Cursor;
use jillclimb_policy::Fault;
use jillclimb_value::{StringId, Value};

/// Decode the two indices. The caller must validate the name against the
/// heap and the target against the active scope chain before using either.
pub fn read<E>(registers: &[Value], key: Cursor) -> Result<(StringId, Option<u32>), Fault<E>> {
    let [name, base] = positions(key, registers.len())?;
    let Some(Value::String(name)) = registers.get(name) else {
        return Err(Fault::InvalidState);
    };
    let target = match registers.get(base) {
        Some(Value::Null) => None,
        Some(Value::Number(value)) => {
            let Some(id) = scope_index(*value) else {
                return Err(Fault::InvalidState);
            };
            Some(id)
        }
        _ => return Err(Fault::InvalidState),
    };
    Ok((*name, target))
}

/// Capture a reference before evaluating any intervening guest operations.
/// Numeric zero denotes the global environment. Null is unresolvable.
pub fn write<E>(
    registers: &mut [Value],
    key: Cursor,
    name: StringId,
    target: Option<u32>,
) -> Result<(), Fault<E>> {
    let indices = positions(key, registers.len())?;
    let [text, base] = registers
        .get_disjoint_mut(indices)
        .map_err(|_| Fault::InvalidState)?;
    *text = Value::String(name);
    *base = if let Some(id) = target {
        Value::Number(f64::from(id))
    } else {
        Value::Null
    };
    Ok(())
}

/// Decode the numeric half of a live or parked reference. Only the exact
/// bits written for a u32 are valid, including positive zero for global scope.
pub fn scope_index(value: f64) -> Option<u32> {
    let id = to_uint32(value);
    (f64::from(id).to_bits() == value.to_bits()).then_some(id)
}

fn positions<E>(key: Cursor, len: usize) -> Result<[usize; 2], Fault<E>> {
    let count = u32::try_from(len).map_err(|_| Fault::Overflow)?;
    let [name, base] = key.pair(count).ok_or(Fault::InvalidState)?;
    let name = usize::try_from(name.0).map_err(|_| Fault::Overflow)?;
    let base = usize::try_from(base.0).map_err(|_| Fault::Overflow)?;
    Ok([name, base])
}
