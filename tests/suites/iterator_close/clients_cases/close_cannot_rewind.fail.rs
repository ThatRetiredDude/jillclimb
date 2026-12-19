//@ check-fail
//@ diagnostic-span: 60..85
pub fn finish(close: jillclimb_iterator_close::CloseAll) { drop(close); drop(close); }
//~^ ERROR E0382
