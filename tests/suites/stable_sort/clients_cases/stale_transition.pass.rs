//@ check-pass
use jillclimb_policy::Cancellation;
use jillclimb_sort_window::{SortError, Window};
pub async fn run(window: &mut Window<'_, impl Cancellation>) -> Result<(), SortError> {
    let step = window.charge(false).await?;
    step.copy(0, 0)
}
