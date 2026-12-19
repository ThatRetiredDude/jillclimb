//@ check-fail
//@ diagnostic-span: 60..71
pub fn visit(copy: jillclimb_array_from::Parked) { let _ = copy.output; }
//~^ ERROR E0616
