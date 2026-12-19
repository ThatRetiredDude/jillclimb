//! Transfer the selected phase between the heap and its parked frame table.
#![no_std]

use core::convert::Infallible;

use jillclimb_policy::{Budget, Fault, Host, RetiredFrame};
use jillclimb_value::ObjectId;

/// Abandoning this loan leaves the generator and its parked frame intact.
#[must_use]
pub struct GeneratorClose<'a, H, T> {
    host: &'a H,
    budget: &'a mut Budget,
    owner: ObjectId,
    state: &'a mut T,
    completed: T,
}

pub const fn prepare<'a, H, T>(
    host: &'a H,
    budget: &'a mut Budget,
    owner: ObjectId,
    state: &'a mut T,
    completed: T,
) -> GeneratorClose<'a, H, T> {
    GeneratorClose {
        host,
        budget,
        owner,
        state,
        completed,
    }
}

/// Only the frame table consumes a phase. Its displaced buffers must stay
/// live until both refunds and the matching phase change have committed.
pub fn retire<'a, H, T, S>(
    close: GeneratorClose<'a, H, T>,
    remove: impl FnOnce(
        &H,
        &'a mut Budget,
        ObjectId,
    ) -> Result<(RetiredFrame<'a>, S), Fault<Infallible>>,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    T: Copy,
{
    let GeneratorClose {
        host,
        budget,
        owner,
        state,
        completed,
    } = close;
    let (refund, storage) = remove(host, budget, owner).map_err(Fault::widen)?;
    *state = completed;
    drop(storage);
    refund.finish(host)
}
