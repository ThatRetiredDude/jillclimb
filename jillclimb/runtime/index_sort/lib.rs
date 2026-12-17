//! In-place indexes for guest-selected records.
#![no_std]

use core::cmp::Ordering;
use core::mem;

use jillclimb_policy::{Budget, Fault, Host, Resource};

enum Step {
    Build(usize),
    Remove(usize),
}

impl Step {
    fn apply<T, K, E, X>(
        self,
        rows: &mut [T],
        field: &impl Fn(&mut T) -> Option<&mut K>,
        compare: &mut impl FnMut(K, K) -> Result<Ordering, E>,
    ) -> Result<(), E>
    where
        K: Copy,
        E: From<Fault<X>>,
    {
        match self {
            Self::Build(root) => sift(rows, root, field, compare),
            Self::Remove(end) => {
                let (last, prefix) = rows
                    .get_mut(..=end)
                    .and_then(<[_]>::split_last_mut)
                    .ok_or(Fault::Capacity)?;
                mem::swap(
                    field(last).ok_or(Fault::Capacity)?,
                    prefix.first_mut().and_then(field).ok_or(Fault::Capacity)?,
                );
                sift(prefix, 0, field, compare)
            }
        }
    }
}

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
    for step in steps(rows.len()) {
        step.apply(rows, &field, &mut compare)?;
    }
    Ok(())
}

/// A single sift descends at most one level per bit of the slice length.
/// Settle its charges before the next sift without borrowing a row across
/// a fuel wait. The comparator itself must do bounded work.
pub async fn sort_funded<T, K, H>(
    host: &H,
    budget: &mut Budget,
    rows: &mut [T],
    field: impl Fn(&mut T) -> Option<&mut K>,
    compare: impl Fn(K, K) -> Ordering,
) -> Result<(), Fault<H::Error>>
where
    K: Copy,
    H: Host,
{
    for step in steps(rows.len()) {
        budget.enter(host).await?;
        step.apply(rows, &field, &mut |a, b| {
            budget.charge(host, Resource::Fuel, 1)?;
            Ok(compare(a, b))
        })?;
    }
    Ok(())
}

fn steps(len: usize) -> impl Iterator<Item = Step> {
    (0..len >> 1)
        .rev()
        .map(Step::Build)
        .chain((1..len).rev().map(Step::Remove))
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

/// Link the selected rows in stable key order without moving the records.
/// Each participating row lends one scratch word, initially ignored. The
/// returned head and every next link use `u32::MAX` for the end of the list.
/// The key must not depend on these temporary links.
pub fn linked<T, K, E, X>(
    rows: &mut [T],
    link: impl Fn(&mut T) -> Option<&mut u32>,
    key: impl Fn(&[T], u32) -> Result<K, E>,
    mut check: impl FnMut() -> Result<(), E>,
) -> Result<u32, E>
where
    K: Ord,
    E: From<Fault<X>>,
{
    // One run of each power-of-two length fits all possible row counts.
    // An occupied bin carries its merged run into the next bin.
    u32::try_from(rows.len()).map_err(|_| Fault::Overflow)?;
    let mut bins = [u32::MAX; 32];
    for at in 0..rows.len() {
        check()?;
        let Some(next) = rows.get_mut(at).and_then(&link) else {
            continue;
        };
        *next = u32::MAX;
        let mut head = u32::try_from(at).map_err(|_| Fault::Overflow)?;
        for bin in &mut bins {
            if *bin == u32::MAX {
                *bin = head;
                break;
            }
            head = merge(rows, *bin, head, &link, &key, &mut check)?;
            *bin = u32::MAX;
        }
    }
    let mut head = u32::MAX;
    for bin in bins {
        if bin != u32::MAX {
            head = merge(rows, bin, head, &link, &key, &mut check)?;
        }
    }
    Ok(head)
}

fn merge<T, K, E, X>(
    rows: &mut [T],
    mut left: u32,
    mut right: u32,
    link: &impl Fn(&mut T) -> Option<&mut u32>,
    key: &impl Fn(&[T], u32) -> Result<K, E>,
    check: &mut impl FnMut() -> Result<(), E>,
) -> Result<u32, E>
where
    K: Ord,
    E: From<Fault<X>>,
{
    let mut head = u32::MAX;
    let mut tail = None;
    loop {
        let done = left == u32::MAX || right == u32::MAX;
        let take_left = if done {
            left != u32::MAX
        } else {
            check()?;
            key(rows, left)? <= key(rows, right)?
        };
        let source = if take_left { &mut left } else { &mut right };
        if let Some(previous) = tail {
            *rows
                .get_mut(previous)
                .and_then(link)
                .ok_or(Fault::Capacity)? = *source;
        } else {
            head = *source;
        }
        if done {
            return Ok(head);
        }
        let at = usize::try_from(*source).map_err(|_| Fault::Overflow)?;
        *source = *rows.get_mut(at).and_then(link).ok_or(Fault::Capacity)?;
        tail = Some(at);
    }
}
