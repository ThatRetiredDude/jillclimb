//@ check-pass
use jillclimb_frames::{Stack, StackHost};
use jillclimb_policy::{Cancellation, Fault, live};
pub fn collect<H: StackHost<usize>>(stack: &mut Stack<'_, H, usize>,
    host: &impl Cancellation) -> Result<(), Fault<core::convert::Infallible>> {
    let (budget, mut frames) = stack.gc_frames();
    let _scratch = budget.reserve_live(host, live::MemoryBytes, 8).map_err(jillclimb_policy::Stop::fault)?;
    frames.visit(|_, _, _| Ok(()))
}
