//@ check-fail
//@ diagnostic-span: 60..84
pub fn finish(close: jillclimb_iterator_close::CloseAll) { let _ = close.remaining; }
//~^ ERROR E0616
