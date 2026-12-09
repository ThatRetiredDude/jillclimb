//! Resumable, ordered copies of indexed properties from a live source.
#![no_std]

use core::pin::pin;

use jillclimb_array_visit::Holes;
use jillclimb_array_write::Action;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

/// Indices and length are fixed before traversal. The source and target
/// can be the same object when a species constructor chooses the result.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub source: ObjectId,
    pub target: ObjectId,
    pub from: usize,
    pub to: usize,
    pub count: usize,
    pub mode: Mode,
}

impl Range {
    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        for start in [self.from, self.to] {
            let end = start.checked_add(self.count).ok_or(Fault::Overflow)?;
            if end > Length::MAX.get() {
                return Err(Fault::InvalidState);
            }
        }
        pin!(self.run(host, budget, heap, 0, None)).await
    }

    fn indices(self, index: usize) -> Option<(usize, usize)> {
        let (read, write) = match self.mode {
            Mode::DenseReverse | Mode::MoveBackward => {
                let read = self.count.checked_sub(index)?.checked_sub(1)?;
                let write = if self.mode == Mode::MoveBackward {
                    read
                } else {
                    index
                };
                (read, write)
            }
            Mode::Dense | Mode::Sparse | Mode::MoveForward => (index, index),
        };
        Some((self.from.checked_add(read)?, self.to.checked_add(write)?))
    }

    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut index: usize,
        mut returned: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut holes = Holes::default();
        while index < self.count {
            budget.charge(host, Resource::Fuel, 1)?;
            let (from, to) = self.indices(index).ok_or(Fault::Overflow)?;
            let step = if let Some((next, value)) = returned.take() {
                pin!(next.resume(host, budget, heap, self.source, from, value)).await?
            } else {
                let mode = match self.mode {
                    Mode::Dense | Mode::DenseReverse => jillclimb_array_read::Mode::Dense,
                    Mode::Sparse | Mode::MoveForward | Mode::MoveBackward => {
                        jillclimb_array_read::Mode::Sparse
                    }
                };
                pin!(jillclimb_array_read::begin(
                    host,
                    budget,
                    heap,
                    self.source,
                    from,
                    mode
                ))
                .await?
            };
            let value = match step {
                jillclimb_array_read::Step::Absent => None,
                jillclimb_array_read::Step::Value(value) => Some(value),
                jillclimb_array_read::Step::Invoke(step) => {
                    return Ok(Some(step.map_resume(|r| Resume {
                        range: self,
                        index,
                        request: Request::Read(r),
                    })));
                }
            };
            index = index.checked_add(1).ok_or(Fault::Overflow)?;
            let action = match (self.mode, value) {
                (Mode::MoveForward | Mode::MoveBackward, Some(value)) => Action::Set(value),
                (Mode::MoveForward | Mode::MoveBackward, None) => Action::Delete,
                (Mode::Sparse, None) => {
                    // Only a sparse copy leaves its destination untouched
                    // for a missing key. Discard the gap at the next effect.
                    let start = from.checked_add(1).ok_or(Fault::Overflow)?;
                    let end = self.from.checked_add(self.count).ok_or(Fault::Overflow)?;
                    let live = holes.skip(host, budget, heap, self.source, start..end, false)?;
                    index = live
                        .start
                        .checked_sub(self.from)
                        .ok_or(Fault::InvalidState)?;
                    continue;
                }
                (Mode::Sparse | Mode::Dense | Mode::DenseReverse, Some(value)) => {
                    Action::Define(value)
                }
                (Mode::Dense | Mode::DenseReverse, None) => return Err(Fault::InvalidState),
            };
            if let Some(step) = pin!(jillclimb_array_write::begin(
                host,
                budget,
                heap,
                self.target,
                to,
                action
            ))
            .await?
            {
                return Ok(Some(step.map_resume(|r| Resume {
                    range: self,
                    index,
                    request: Request::Write(r),
                })));
            }
            if value.is_none()
                && self.mode == Mode::MoveBackward
                && self.source == self.target
                && from < to
            {
                // After a synchronous delete, both remaining ranges lie
                // below `to`. Skip only where *both* the read and deletion
                // fall in a gap on the receiver and its prototype chain.
                let live = holes.skip(host, budget, heap, self.source, self.from..to, true)?;
                let skip = from.saturating_sub(live.end);
                index = index.checked_add(skip).ok_or(Fault::Overflow)?;
            } else {
                holes = Holes::default();
            }
        }
        Ok(None)
    }
}

/// Copies create own data properties. Moves apply strict Set or Delete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Absent properties leave the target untouched.
    Sparse,
    /// Read through holes.
    Dense,
    /// Read through holes, visiting the source backwards and writing forwards.
    DenseReverse,
    MoveForward,
    MoveBackward,
}

/// Reads resume at their original index. After a successful write the next
/// iteration reads the live source again.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    range: Range,
    index: usize,
    request: Request,
}

impl Resume {
    pub const fn range(self) -> Range {
        self.range
    }

    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Option<CallStep<Self>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(value)?;
        let returned = match self.request {
            Request::Read(read) => Some((read, value)),
            Request::Write(write) => {
                if !write.accepted(value)? {
                    return Ok(Some(CallStep::Complete(BuiltinStep::Error(
                        ErrorKind::Type,
                    ))));
                }
                None
            }
        };
        pin!(self.range.run(host, budget, heap, self.index, returned)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Request {
    Read(jillclimb_array_read::Resume),
    Write(jillclimb_array_write::Resume),
}
