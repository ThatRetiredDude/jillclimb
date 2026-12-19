//@ check-fail
//@ diagnostic-span: 19..103
use jillclimb_intl_option::Step;
pub fn argument() -> jillclimb_call::CallStep<jillclimb_intl_option::Conversion> { Step::Ready(None) }
//~^ ERROR E0308
