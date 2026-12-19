//@ check-fail
//@ diagnostic-span: 5..109
use jillclimb_policy::{Budget, Cancellation};
use jillclimb_sort_window::{SavedWindow, SortError};
use jillclimb_value::Value;
pub fn run(saved: &mut SavedWindow, host: &impl Cancellation, budget: &mut Budget,
           values: &mut [Value]) -> Result<(), SortError> {
    saved.account = budget.account().ok_or(SortError::Overflow)?; let _ = saved.open(host, budget, values)?;
    //~^ ERROR E0616
    Ok(())
}
