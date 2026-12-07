//! Ownership of a temporary property list during one native frame step.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_call::CallStep;
use jillclimb_heap::{Heap, HeapHost, Keys};
use jillclimb_policy::{Budget, Fault};

/// Guard the innermost list before acquiring any more host storage.
/// A guest call transfers ownership back to the initiating VM frame.
pub struct KeyScope<'a, H: HeapHost> {
    keys: Option<Keys>,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<'a, H: HeapHost> KeyScope<'a, H> {
    pub fn new(
        keys: Keys,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        Self::optional(Some(keys), budget, heap)
    }

    /// Take ownership before a native future is first polled. An earlier
    /// phase of the same operation may have no active scratch frame yet.
    pub fn optional(
        keys: Option<Keys>,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        if let Some(keys) = keys {
            keys.check(heap)?;
        }
        Ok(Self { keys, budget, heap })
    }

    pub const fn parts(&mut self) -> (&mut Budget, &mut Heap<H>) {
        (self.budget, self.heap)
    }

    /// The next phase or native frame takes ownership of a completed list.
    pub fn transfer(mut self) -> Result<Keys, Fault<H::Error>> {
        let keys = self.keys.ok_or(Fault::InvalidState)?;
        keys.check(self.heap)?;
        self.keys = None;
        Ok(keys)
    }

    /// The resume token in a guest call must carry a copy of the
    /// cursor. All other outcomes end this list's lifetime.
    pub fn finish<R>(
        mut self,
        step: Result<CallStep<R>, Fault<H::Error>>,
    ) -> Result<CallStep<R>, Fault<H::Error>>
    where
        R: Copy,
    {
        let Some(keys) = self.keys.take() else {
            return step;
        };
        if matches!(step, Ok(CallStep::Call { .. } | CallStep::Forward { .. })) {
            keys.check(self.heap)?;
        } else {
            keys.release(self.budget, self.heap)?;
        }
        step
    }
}

impl<H: HeapHost> Drop for KeyScope<'_, H> {
    fn drop(&mut self) {
        if let Some(keys) = self.keys.take()
            && keys.release(self.budget, self.heap).is_err()
        {
            self.budget.invalidate();
        }
    }
}
