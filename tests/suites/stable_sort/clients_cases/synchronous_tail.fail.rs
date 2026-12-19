//@ check-fail
//@ diagnostic-span: 13..57
use jillclimb_policy::{Cancellation, Resource};
use jillclimb_sort_window::Window;
pub async fn tail(window: &mut Window<'_, impl Cancellation>, host: &impl Cancellation) {
    let _ = window.budget.spend(host, Resource::Fuel, 1);
    //~^ ERROR E0616
}
