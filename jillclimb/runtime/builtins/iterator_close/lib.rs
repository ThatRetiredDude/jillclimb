//! ECMA-262 §7.4.12 `IteratorCloseAll`. Walk the remaining inputs in
//! reverse order while preserving the first abrupt completion.
#![no_std]

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_iterator_record::Closing;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    remaining: u32,
    closing: PendingGetter<Closing>,
}

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        self.closing
            .enter(heap)
            .is_ok_and(|next| next.preserves_throw())
    }

    pub const fn resume(self, result: Result<Value, Value>) -> CloseAll {
        CloseAll {
            remaining: self.remaining,
            state: State::Returned(self.closing, result),
        }
    }
}

/// Only an outstanding method lookup or call can resume a close. Each
/// native run borrows the input list and the heap until the next guest call.
#[must_use]
pub struct CloseAll {
    remaining: u32,
    state: State,
}

enum State {
    Start(BuiltinStep),
    Returned(PendingGetter<Closing>, Result<Value, Value>),
}

impl CloseAll {
    pub const fn new(count: u32, completion: BuiltinStep) -> Self {
        Self {
            remaining: count,
            state: State::Start(completion),
        }
    }

    pub async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        at: impl Fn(&Heap<H>, u32) -> Result<Option<ObjectId>, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_payer(budget)?;
        let mut completion = match self.state {
            State::Start(value) => value,
            State::Returned(closing, result) => {
                let step = closing.enter(heap)?.resume(host, budget, heap, result)?;
                match step {
                    CallStep::Complete(value) => value,
                    CallStep::Call { .. } | CallStep::Forward { .. } => {
                        return suspend(heap, self.remaining, step);
                    }
                }
            }
        };
        // A completed lookup that made no guest call is idempotent on
        // the borrowed heap. Never retain this fact across a getter, trap
        // or return method. Identical live records still call it separately.
        let mut completed = None;
        for remaining in (0..self.remaining).rev() {
            budget.charge_fuel(host, 1).await?;
            let Some(object) = at(heap, remaining)? else {
                continue;
            };
            if completed == Some(object) {
                continue;
            }
            let step = Closing::begin(host, budget, heap, object, completion)?;
            match step {
                CallStep::Complete(outcome) => {
                    completed = Some(object);
                    completion = outcome;
                }
                CallStep::Call { .. } | CallStep::Forward { .. } => {
                    return suspend(heap, remaining, step);
                }
            }
        }
        budget.check(host)?;
        Ok(CallStep::Complete(completion))
    }
}

/// Both a return getter and its resulting call retain heap-local values.
fn suspend<H>(
    heap: &mut Heap<H>,
    remaining: u32,
    step: CallStep<Closing>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    step.try_map_resume(|closing| {
        Ok(Resume {
            remaining,
            closing: heap.suspend_getter(closing)?,
        })
    })
}
