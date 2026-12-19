//@ check-fail
//@ diagnostic-span: 51..70
pub fn fill(keys: jillclimb_heap::ViewKeys<'_>) { let _ = keys.names; }
//~^ ERROR E0616
