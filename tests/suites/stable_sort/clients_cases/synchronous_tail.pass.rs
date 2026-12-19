//@ check-pass
use jillclimb_policy::{Cancellation, Resource};
use jillclimb_sort_window::Window;
pub async fn tail(window: &mut Window<'_, impl Cancellation>, host: &impl Cancellation) {
    let _ = window.charge(false).await;
}
