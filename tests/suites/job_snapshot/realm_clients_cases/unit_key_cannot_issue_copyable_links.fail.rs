//@ check-fail
//@ diagnostic-span: 42..61
pub fn issue() { let _ = jillclimb_jobs::Requests::owned(()); }
//~^ ERROR E0277
