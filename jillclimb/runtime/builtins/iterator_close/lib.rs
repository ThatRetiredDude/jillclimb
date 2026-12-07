//! ECMA-262 §7.4.12 `IteratorCloseAll`. Walk the remaining inputs in
//! reverse order while preserving the first abrupt completion.
#![forbid(unsafe_code)]
#![no_std]

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::Progress;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    remaining: u32,
    closing: jillclimb_iterator_record::Resume,
}

impl Resume {
    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
        at: impl Fn(u32) -> Result<Option<ObjectId>, Fault<H::Error>>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Progress::Step(step) = self.closing.resume(host, budget, heap, result)? else {
            return Err(Fault::InvalidState);
        };
        match step {
            CallStep::Complete(completion) => {
                begin(host, budget, heap, self.remaining, completion, at)
            }
            CallStep::Call { .. } | CallStep::Forward { .. } => {
                Ok(step.map_resume(|closing| Self { closing, ..self }))
            }
        }
    }
}

/// The caller retains the input list. Finished inputs have no object
/// and are skipped. Identical objects in distinct live records each close.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    count: u32,
    mut completion: BuiltinStep,
    at: impl Fn(u32) -> Result<Option<ObjectId>, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    for remaining in (0..count).rev() {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(object) = at(remaining)? else {
            continue;
        };
        let Progress::Step(step) =
            jillclimb_iterator_record::close(host, budget, heap, object, completion)?
        else {
            return Err(Fault::InvalidState);
        };
        match step {
            CallStep::Complete(outcome) => completion = outcome,
            CallStep::Call { .. } | CallStep::Forward { .. } => {
                return Ok(step.map_resume(|closing| Resume { remaining, closing }));
            }
        }
    }
    budget.check(host)?;
    Ok(CallStep::Complete(completion))
}
