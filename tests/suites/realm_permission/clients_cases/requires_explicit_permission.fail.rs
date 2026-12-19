//@ check-fail
//@ diagnostic-span: 13..37
use jillclimb_policy::{Budget, Cancellation, Host};
use jillclimb_realm_permission::{SecondaryRealmHost, authorize};
pub fn check<T: Host, P: Cancellation + SecondaryRealmHost>(_host: &T, live: &P, budget: &mut Budget) {
    let _ = authorize(_host, budget);
    //~^ ERROR E0277
}
