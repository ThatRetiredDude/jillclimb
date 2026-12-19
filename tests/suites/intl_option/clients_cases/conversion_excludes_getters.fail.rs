//@ check-fail
//@ diagnostic-span: 17..76
use jillclimb_intl_option::Conversion;
pub fn argument(next: jillclimb_intl_option::Resume) -> Conversion { next }
//~^ ERROR E0308
