//@ check-pass
use jillclimb_policy::{Budget, Cancellation};
use jillclimb_sort_window::{SavedWindow, SortError};
use jillclimb_value::Value;
pub fn run(saved: &mut SavedWindow, host: &impl Cancellation, budget: &mut Budget,
           values: &mut [Value]) -> Result<(), SortError> {
    let _ = saved.open(host, budget, values)?;
    Ok(())
}
