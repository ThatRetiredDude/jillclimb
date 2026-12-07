//! Stable bottom-up merges for ECMAScript `SortIndexedProperties`.
//! Comparisons return to the VM. The caller retains the same metered
//! window of values until sorting finishes or a comparison throws.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use jillclimb_policy::{Budget, Fault, Host, Resource};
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
    pub fn accept<H>(
        self,
        host: &H,
        budget: &mut Budget,
        values: &mut [Value],
        order: Ordering,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: Host,
    {
        self.merge(host, budget, values, Some(order))
    }

    fn merge<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        values: &mut [Value],
        mut order: Option<Ordering>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: Host,
    {
        budget.check(host)?;
        let size = slots(self.count).ok_or(Fault::Overflow)?;
        let window = values.get_mut(..size).ok_or(Fault::Capacity)?;
        let (low, high) = window
            .split_at_mut_checked(self.count)
            .ok_or(Fault::Capacity)?;
        while self.width < self.count {
            budget.charge(host, Resource::Fuel, 1)?;
            let (source, dest) = if self.upper {
                (&*high, &mut *low)
            } else {
                (&*low, &mut *high)
            };
            let tail = source.get(self.base..).ok_or(Fault::InvalidState)?;
            let (left, right) = tail
                .split_at_checked(tail.len().min(self.width))
                .ok_or(Fault::InvalidState)?;
            let right = right
                .get(..right.len().min(self.width))
                .ok_or(Fault::InvalidState)?;
            let next = self
                .base
                .checked_add(self.left)
                .and_then(|n| n.checked_add(self.right))
                .ok_or(Fault::Overflow)?;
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
                        self.width = self.width.checked_mul(2).ok_or(Fault::Overflow)?;
                    }
                    continue;
                }
            };
            *dest.get_mut(next).ok_or(Fault::InvalidState)? = value;
            *used = used.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(Step::Done {
            first: if self.upper { self.count } else { 0 },
            count: self.count,
        })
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
pub fn start<H>(
    host: &H,
    budget: &mut Budget,
    values: &mut [Value],
    count: usize,
) -> Result<Step, Fault<H::Error>>
where
    H: Host,
{
    Resume {
        count,
        width: 1,
        base: 0,
        left: 0,
        right: 0,
        upper: false,
    }
    .merge(host, budget, values, None)
}
