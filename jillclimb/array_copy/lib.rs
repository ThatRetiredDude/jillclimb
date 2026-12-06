//! Resumable, ordered copies of indexed properties from a live source.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use length::Length;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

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
        let cursor = Resume {
            range: self,
            index: 0,
            read: None,
        };
        pin!(cursor.run(host, budget, heap, None)).await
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

/// A getter resumes at its original index. A setter resumes at the next.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    range: Range,
    index: usize,
    read: Option<array_read::Resume>,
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
        let returned = self.read.map(|r| (r, value));
        pin!(self.run(host, budget, heap, returned)).await
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut returned: Option<(array_read::Resume, Value)>,
    ) -> Result<Option<CallStep<Self>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let range = self.range;
        while self.index < range.count {
            budget.charge(host, Resource::Fuel, 1)?;
            let (from, to) = range.indices(self.index).ok_or(Fault::Overflow)?;
            let step = if let Some((next, value)) = returned.take() {
                pin!(next.resume(host, budget, heap, range.source, from, value)).await?
            } else {
                let mode = match range.mode {
                    Mode::Dense | Mode::DenseReverse => array_read::Mode::Dense,
                    Mode::Sparse | Mode::MoveForward | Mode::MoveBackward => {
                        array_read::Mode::Sparse
                    }
                };
                pin!(array_read::begin(
                    host,
                    budget,
                    heap,
                    range.source,
                    from,
                    mode
                ))
                .await?
            };
            let value = match step {
                array_read::Step::Absent => None,
                array_read::Step::Value(value) => Some(value),
                array_read::Step::Invoke(step) => {
                    return Ok(Some(step.map_resume(|r| Self {
                        read: Some(r),
                        ..self
                    })));
                }
            };
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            let ok = match range.mode {
                Mode::MoveForward | Mode::MoveBackward => {
                    if let Some(value) = value {
                        let result = pin!(array_write::set(
                            host,
                            budget,
                            heap,
                            range.target,
                            to,
                            value
                        ))
                        .await?;
                        self.read = None;
                        if let Some(step) = result.step(range.target, value, self) {
                            return Ok(Some(step));
                        }
                        true
                    } else {
                        array_write::delete(host, budget, heap, range.target, to)?
                    }
                }
                Mode::Sparse if value.is_none() => true,
                Mode::Sparse | Mode::Dense | Mode::DenseReverse => {
                    let value = value.unwrap_or(Value::Undefined);
                    pin!(array_write::define(
                        host,
                        budget,
                        heap,
                        range.target,
                        to,
                        value
                    ))
                    .await?
                }
            };
            if !ok {
                return Ok(Some(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Type,
                ))));
            }
        }
        Ok(None)
    }
}
