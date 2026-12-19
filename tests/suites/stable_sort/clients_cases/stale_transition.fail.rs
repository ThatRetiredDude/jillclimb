//@ check-fail
//@ diagnostic-span: 5..56
use jillclimb_policy::Cancellation;
use jillclimb_sort_window::{SortError, Window};
pub async fn run(window: &mut Window<'_, impl Cancellation>) -> Result<(), SortError> {
    let step = window.charge(false).await?;
    let _ = window.charge(true).await?; step.copy(0, 0)
    //~^ ERROR E0499
}
