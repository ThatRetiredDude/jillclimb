//@ check-fail
//@ diagnostic-span: 28..43
use jillclimb_buffer_span::Overlap;
pub fn mode() -> Overlap { Overlap::Within }
//~^ ERROR E0599
