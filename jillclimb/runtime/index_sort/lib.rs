//! In-place indexes for verification of guest-selected records.
#![no_std]

use core::cmp::Ordering;
use core::mem;

use jillclimb_policy::Fault;

/// Sort only the projected field. This keeps the original record order
/// and all links intact when temporary index storage lives in the rows.
/// Heapsort bounds comparisons independently of input order. Callers
/// check cancellation or charge verification work at each comparison.
pub fn sort<T, K, E, X>(
    rows: &mut [T],
    field: impl Fn(&mut T) -> Option<&mut K>,
    mut compare: impl FnMut(K, K) -> Result<Ordering, E>,
) -> Result<(), E>
where
    K: Copy,
    E: From<Fault<X>>,
{
    for root in (0..rows.len() >> 1).rev() {
        sift(rows, root, &field, &mut compare)?;
    }
    for end in (1..rows.len()).rev() {
        let (last, prefix) = rows
            .get_mut(..=end)
            .and_then(<[_]>::split_last_mut)
            .ok_or(Fault::Capacity)?;
        mem::swap(
            field(last).ok_or(Fault::Capacity)?,
            prefix.first_mut().and_then(&field).ok_or(Fault::Capacity)?,
        );
        sift(prefix, 0, &field, &mut compare)?;
    }
    Ok(())
}

fn sift<T, K, E, X>(
    rows: &mut [T],
    mut root: usize,
    field: &impl Fn(&mut T) -> Option<&mut K>,
    compare: &mut impl FnMut(K, K) -> Result<Ordering, E>,
) -> Result<(), E>
where
    K: Copy,
    E: From<Fault<X>>,
{
    let item = *rows.get_mut(root).and_then(field).ok_or(Fault::Capacity)?;
    while root < rows.len() >> 1 {
        let left = root
            .checked_mul(2)
            .and_then(|n| n.checked_add(1))
            .ok_or(Fault::Overflow)?;
        let right = left.checked_add(1).ok_or(Fault::Overflow)?;
        let mut child = left;
        let mut larger = *rows.get_mut(left).and_then(field).ok_or(Fault::Capacity)?;
        if let Some(other) = rows.get_mut(right) {
            let other = *field(other).ok_or(Fault::Capacity)?;
            if compare(larger, other)? == Ordering::Less {
                child = right;
                larger = other;
            }
        }
        if compare(item, larger)? != Ordering::Less {
            break;
        }
        *rows.get_mut(root).and_then(field).ok_or(Fault::Capacity)? = larger;
        root = child;
    }
    *rows.get_mut(root).and_then(field).ok_or(Fault::Capacity)? = item;
    Ok(())
}
