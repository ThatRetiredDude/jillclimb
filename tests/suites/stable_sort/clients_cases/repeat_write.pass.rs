//@ check-pass
use jillclimb_sort_window::Advance;
pub fn copy(step: Advance<'_, impl jillclimb_policy::Cancellation>, a: usize, b: usize) {
    let _ = step.copy(0, a);
}
