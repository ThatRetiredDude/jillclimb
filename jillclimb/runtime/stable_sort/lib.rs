//! Stable bottom-up merges for ECMAScript `SortIndexedProperties`.
//! Comparisons return to the VM. The caller retains the same metered
//! window of values until sorting finishes or a comparison throws.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use jillclimb_policy::{Budget, Cancellation};
use jillclimb_sort_window::{SavedWindow, Window};
use jillclimb_value::Value;

pub use jillclimb_sort_window::{SortError, slots};

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Compare(Resume),
    Done { first: usize, count: usize },
}

/// Both operands belong to the saved comparison, even across guest calls.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    window: SavedWindow,
    width: usize,
    position: usize,
    right: usize,
    pair: [Value; 2],
}

impl Resume {
    pub const fn pair(&self) -> [Value; 2] {
        self.pair
    }

    /// Accept a completed comparison. Equality takes the earlier item.
    pub async fn accept(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        values: &mut [Value],
        order: Ordering,
    ) -> Result<Step, SortError> {
        let window = self.window.open(cancel, budget, values)?;
        // A paused comparison always has a left item. Runs are aligned to
        // their power-of-two width, so its position also encodes their base.
        let mask = self.width.checked_sub(1).ok_or(SortError::InvalidCursor)?;
        Cursor {
            window: self.window,
            width: self.width,
            base: self.position & !mask,
            left: self.position & mask,
            right: self.right,
        }
        .merge(window, Some((self.pair, order)))
        .await
    }
}

/// The two runs starting at `base` contain at most `width` items each.
/// `left` and `right` count items already consumed from each run.
struct Cursor {
    window: SavedWindow,
    width: usize,
    base: usize,
    left: usize,
    right: usize,
}

impl Cursor {
    async fn merge(
        mut self,
        mut window: Window<'_, impl Cancellation>,
        mut order: Option<([Value; 2], Ordering)>,
    ) -> Result<Step, SortError> {
        let count = self.window.count();
        // Each doubling exchanges the two runs. Recover the side from
        // the pass number without enlarging every saved native frame.
        let mut upper = !self.width.trailing_zeros().is_multiple_of(2);
        while self.width < count {
            // The winning side can exhaust a run. Admit every move,
            // including the rest of the other run with no comparator.
            let advance = window.charge(upper).await?;
            let source = advance.source();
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
            let (offset, used) = match (left.get(self.left), right.get(self.right)) {
                (Some(&left), Some(&right)) => {
                    let Some(([first, second], result)) = order.take() else {
                        return Ok(Step::Compare(Resume {
                            window: self.window,
                            width: self.width,
                            position: self
                                .base
                                .checked_add(self.left)
                                .ok_or(SortError::Overflow)?,
                            right: self.right,
                            pair: [left, right],
                        }));
                    };
                    // Host frame storage can move or reorder during the call.
                    if !first.same_value(left) || !second.same_value(right) {
                        return Err(SortError::InvalidCursor);
                    }
                    match result {
                        Ordering::Greater => (self.width, &mut self.right),
                        Ordering::Less | Ordering::Equal => (0, &mut self.left),
                    }
                }
                (Some(_), None) => (0, &mut self.left),
                (None, Some(_)) => (self.width, &mut self.right),
                (None, None) => {
                    self.left = 0;
                    self.right = 0;
                    self.base = next;
                    if next == count {
                        self.base = 0;
                        upper = !upper;
                        self.width = self.width.checked_mul(2).ok_or(SortError::Overflow)?;
                    }
                    continue;
                }
            };
            let from = self
                .base
                .checked_add(offset)
                .and_then(|start| start.checked_add(*used))
                .ok_or(SortError::Overflow)?;
            advance.copy(next, from)?;
            *used = used.checked_add(1).ok_or(SortError::Overflow)?;
        }
        Ok(Step::Done {
            first: if upper { count } else { 0 },
            count,
        })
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
    let mut window = Window::new(cancel, budget, values, count)?;
    if count < 2 {
        return Ok(Step::Done { first: 0, count });
    }
    Cursor {
        window: window.save()?,
        width: 1,
        base: 0,
        left: 0,
        right: 0,
    }
    .merge(window, None)
    .await
}
