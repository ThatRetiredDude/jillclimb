//@ check-fail
//@ diagnostic-span: 51..74
pub fn fill(keys: jillclimb_heap::ViewKeys<'_>) { drop(keys); drop(keys); }
//~^ ERROR E0382
