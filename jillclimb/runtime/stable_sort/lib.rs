//! Stable bottom-up merges for ECMAScript `SortIndexedProperties`.
//! Comparisons return to the VM. The caller retains the same metered
//! window of values until sorting finishes or a comparison throws.
#![no_std]

use core::cmp::Ordering;
use core::error::Error;
use core::fmt;

use jillclimb_policy::{Budget, Cancellation, Fault, Stop};
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Compare {
        left: Value,
        right: Value,
        resume: Resume,
    },
    Done {
        first: usize,
        count: usize,
    },
}

/// The two runs starting at `base` contain at most `width` items each.
/// `left` and `right` count items already consumed from each run.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    count: usize,
    width: usize,
    base: usize,
    left: usize,
    right: usize,
    upper: bool,
}

impl Resume {
    /// Accept a completed comparison. Equality takes the earlier item.
    pub async fn accept(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        values: &mut [Value],
        order: Ordering,
    ) -> Result<Step, SortError> {
        self.merge(cancel, budget, values, Some(order)).await
    }

    async fn merge(
        mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        values: &mut [Value],
        mut order: Option<Ordering>,
    ) -> Result<Step, SortError> {
        budget.poll(cancel).map_err(SortError::Stopped)?;
        let size = slots(self.count).ok_or(SortError::Overflow)?;
        let window = values.get_mut(..size).ok_or(SortError::Capacity)?;
        let (low, high) = window
            .split_at_mut_checked(self.count)
            .ok_or(SortError::Capacity)?;
        while self.width < self.count {
            // The winning side can exhaust a run. Admit every move,
            // including the rest of the other run with no comparator.
            budget.fuel(cancel, 1).await.map_err(SortError::Stopped)?;
            let (source, dest) = if self.upper {
                (&*high, &mut *low)
            } else {
                (&*low, &mut *high)
            };
            let tail = source.get(self.base..).ok_or(SortError::InvalidCursor)?;
            let (left, right) = tail
                .split_at_checked(tail.len().min(self.width))
                .ok_or(SortError::InvalidCursor)?;
            let right = right
                .get(..right.len().min(self.width))
                .ok_or(SortError::InvalidCursor)?;
            let next = self
                .base
                .checked_add(self.left)
                .and_then(|n| n.checked_add(self.right))
                .ok_or(SortError::Overflow)?;
            let (value, used) = match (left.get(self.left), right.get(self.right)) {
                (Some(&left), Some(&right)) => match order.take() {
                    None => {
                        return Ok(Step::Compare {
                            left,
                            right,
                            resume: self,
                        });
                    }
                    Some(Ordering::Greater) => (right, &mut self.right),
                    Some(Ordering::Less | Ordering::Equal) => (left, &mut self.left),
                },
                (Some(&value), None) => (value, &mut self.left),
                (None, Some(&value)) => (value, &mut self.right),
                (None, None) => {
                    self.left = 0;
                    self.right = 0;
                    self.base = next;
                    if next == self.count {
                        self.base = 0;
                        self.upper = !self.upper;
                        self.width = self.width.checked_mul(2).ok_or(SortError::Overflow)?;
                    }
                    continue;
                }
            };
            *dest.get_mut(next).ok_or(SortError::InvalidCursor)? = value;
            *used = used.checked_add(1).ok_or(SortError::Overflow)?;
        }
        Ok(Step::Done {
            first: if self.upper { self.count } else { 0 },
            count: self.count,
        })
    }
}

/// A merge may wait for fuel but cannot produce a guest exception.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortError {
    Capacity,
    Overflow,
    InvalidCursor,
    Stopped(Stop),
}

impl<E> From<SortError> for Fault<E> {
    fn from(error: SortError) -> Self {
        match error {
            SortError::Capacity => Self::Capacity,
            SortError::Overflow => Self::Overflow,
            SortError::InvalidCursor => Self::InvalidState,
            SortError::Stopped(stop) => stop.fault(),
        }
    }
}

impl fmt::Display for SortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capacity => f.write_str("sort workspace too short"),
            Self::Overflow => f.write_str("sort workspace size overflow"),
            Self::InvalidCursor => f.write_str("invalid merge cursor"),
            Self::Stopped(stop) => stop.fmt(f),
        }
    }
}

impl Error for SortError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Stopped(stop) => Some(stop),
            Self::Capacity | Self::Overflow | Self::InvalidCursor => None,
        }
    }
}

/// Input and output alternate between two adjacent regions of equal size.
pub const fn slots(count: usize) -> Option<usize> {
    if count < 2 {
        Some(count)
    } else {
        count.checked_mul(2)
    }
}

/// The first `count` slots must contain the collected items. Any other
/// slots are overwritten before being read. No borrows escape a step.
pub async fn start(
    cancel: &impl Cancellation,
    budget: &mut Budget,
    values: &mut [Value],
    count: usize,
) -> Result<Step, SortError> {
    Resume {
        count,
        width: 1,
        base: 0,
        left: 0,
        right: 0,
        upper: false,
    }
    .merge(cancel, budget, values, None)
    .await
}
