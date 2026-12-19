//! Resumable, ordered copies of indexed properties from a live source.
#![no_std]

use core::pin::pin;

use jillclimb_array_visit::Holes;
use jillclimb_array_write::Action;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_array_read::Destination;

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
        pin!(self.begin_in(host, budget, &mut Destination::Live(heap))).await
    }

    /// Return the traversal future directly so a private or live move
    /// does not retain another poll frame while setting each property.
    pub fn begin_in<H>(
        self,
        host: &H,
        budget: &mut Budget,
        destination: &mut Destination<'_, '_, H>,
    ) -> impl Future<Output = Result<Option<CallStep<Resume>>, Fault<H::Error>>>
    where
        H: HeapHost,
    {
        self.run(host, budget, destination, Start::Enter)
    }

    fn check<H>(self, host: &H, budget: &mut Budget, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        budget.check(host)?;
        for start in [self.from, self.to] {
            let end = start.checked_add(self.count).ok_or(Fault::Overflow)?;
            if end > Length::MAX.get() {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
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

    /// A completed read can move to a write, skip a gap, or suspend for
    /// guest code. Finish synchronous checks and build any continuation
    /// outside the poll frame shared by all writes.
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        destination: &mut Destination<'_, '_, H>,
        start: Start,
    ) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (index, mut returned) = match start {
            Start::Enter => {
                self.check(host, budget, destination.heap())?;
                (0, None)
            }
            Start::Continue(index, returned) => (index, returned),
        };
        let mut state = Cursor {
            index,
            holes: Holes::default(),
            pending: None,
        };
        let result = loop {
            if state.pending.is_some() || state.index >= self.count {
                break Ok(());
            }
            if let Err(e) = budget.charge_fuel(host, 1).await {
                break Err(e);
            }
            let Some((from, to)) = self.indices(state.index) else {
                break Err(Fault::Overflow);
            };
            let step = if let Some((next, value)) = returned.take() {
                pin!(next.resume(host, budget, destination.heap(), value)).await
            } else {
                let mode = match self.mode {
                    Mode::Dense | Mode::DenseReverse => jillclimb_array_read::Mode::Dense,
                    Mode::Sparse | Mode::MoveForward | Mode::MoveBackward => {
                        jillclimb_array_read::Mode::Sparse
                    }
                };
                pin!(jillclimb_array_read::begin_in(
                    host,
                    budget,
                    destination,
                    self.source,
                    from,
                    mode
                ))
                .await
            };
            let write = match step.and_then(|step| {
                self.prepare(host, budget, destination, &mut state, step, (from, to))
            }) {
                Ok(Some(write)) => write,
                Ok(None) => continue,
                Err(e) => break Err(e),
            };
            let pending = pin!(jillclimb_array_write::begin(
                host,
                budget,
                destination.heap(),
                write.range.target,
                write.to,
                write.action
            ))
            .await;
            if let Err(e) =
                pending.and_then(|pending| write.advance(host, budget, destination, pending))
            {
                break Err(e);
            }
        };
        result.map(|()| state.pending)
    }

    fn prepare<'turn, H>(
        &'turn self,
        host: &H,
        budget: &mut Budget,
        destination: &mut Destination<'_, '_, H>,
        state: &'turn mut Cursor,
        step: jillclimb_array_read::Step,
        (from, to): (usize, usize),
    ) -> Result<Option<Write<'turn>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut index = state.index;
        let value = match step {
            jillclimb_array_read::Step::Absent => None,
            jillclimb_array_read::Step::Value(value) => Some(value),
            jillclimb_array_read::Step::Invoke(step) => {
                if matches!(step, CallStep::Complete(_))
                    && matches!(destination, Destination::Private(_))
                {
                    budget.check(host)?;
                }
                let pending = step.map_resume(|read| Resume {
                    index,
                    request: Request::Read(*self, read),
                });
                state.pending = Some(pending);
                return Ok(None);
            }
        };
        let heap = destination.heap();
        index = index.checked_add(1).ok_or(Fault::Overflow)?;
        let action = match (self.mode, value) {
            (Mode::MoveForward | Mode::MoveBackward, Some(value)) => Action::Set(value),
            (Mode::MoveForward | Mode::MoveBackward, None) => Action::Delete,
            (Mode::Sparse, None) => {
                // Only a sparse copy leaves its destination untouched
                // for a missing key. Discard the gap at the next effect.
                let start = from.checked_add(1).ok_or(Fault::Overflow)?;
                let end = self.from.checked_add(self.count).ok_or(Fault::Overflow)?;
                let live = state
                    .holes
                    .skip(host, budget, heap, self.source, start..end, false)?;
                index = live
                    .start
                    .checked_sub(self.from)
                    .ok_or(Fault::InvalidState)?;
                state.index = index;
                return Ok(None);
            }
            (Mode::Sparse | Mode::Dense | Mode::DenseReverse, Some(value)) => Action::Define(value),
            (Mode::Dense | Mode::DenseReverse, None) => return Err(Fault::InvalidState),
        };

        state.index = index;
        Ok(Some(Write {
            range: self,
            state,
            from,
            to,
            action,
        }))
    }
}

struct Cursor {
    index: usize,
    holes: Holes,
    pending: Option<CallStep<Resume>>,
}

/// A successful read reserves the next write on this traversal.
/// Finish it before inspecting or updating progress again.
struct Write<'turn> {
    range: &'turn Range,
    state: &'turn mut Cursor,
    from: usize,
    to: usize,
    action: Action,
}
impl Write<'_> {
    fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        destination: &mut Destination<'_, '_, H>,
        pending: Option<CallStep<jillclimb_array_write::Resume>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Self {
            range,
            state,
            from,
            to,
            action,
        } = self;
        let mut index = state.index;
        let heap = destination.heap();
        if let Some(step) = pending {
            let pending =
                destination
                    .suspend(host, budget, step, *range)?
                    .map_resume(|(range, r)| Resume {
                        index,
                        request: Request::Write(range, r),
                    });
            state.pending = Some(pending);
            return Ok(());
        }
        if matches!(action, Action::Delete)
            && range.mode == Mode::MoveBackward
            && range.source == range.target
            && from < to
        {
            // After a synchronous delete, both remaining ranges lie
            // below `to`. Skip only where *both* the read and deletion
            // fall in a gap on the receiver and its prototype chain.
            let live = state
                .holes
                .skip(host, budget, heap, range.source, range.from..to, true)?;
            let skip = from.saturating_sub(live.end);
            index = index.checked_add(skip).ok_or(Fault::Overflow)?;
        } else {
            state.holes = Holes::default();
        }
        state.index = index;
        Ok(())
    }
}

enum Start {
    Enter,
    Continue(usize, Option<(jillclimb_array_read::Resume, Value)>),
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
    index: usize,
    request: Request,
}

impl Resume {
    pub fn range<H>(self, heap: &Heap<H>) -> Result<Range, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.request {
            Request::Read(range, read) => {
                read.check_heap(heap)?;
                Ok(range)
            }
            Request::Write(range, _) => range.enter(heap),
        }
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
        let range = self.range(heap)?;
        heap.check_payer(budget)?;
        budget.check(host)?;
        heap.check_value(value)?;
        let returned = match self.request {
            Request::Read(_, read) => Some((read, value)),
            Request::Write(_, write) => {
                if !write.accepted(value)? {
                    return Ok(Some(CallStep::Complete(BuiltinStep::Error(
                        ErrorKind::Type,
                    ))));
                }
                None
            }
        };
        pin!(range.run(
            host,
            budget,
            &mut Destination::Live(heap),
            Start::Continue(self.index, returned)
        ))
        .await
    }
}

#[derive(Clone, Copy, Debug)]
enum Request {
    Read(Range, jillclimb_array_read::Resume),
    Write(PendingGetter<Range>, jillclimb_array_write::Resume),
}
