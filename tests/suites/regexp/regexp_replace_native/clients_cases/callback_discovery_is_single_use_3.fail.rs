//@ check-fail
//@ diagnostic-span: 5..53
use jillclimb_regexp_replace::Sequence;
use jillclimb_regexp_replace_native::begin;
pub fn start(plan: Sequence) {
    let _ = plan.subject; let _ = begin::<()>(plan);
    //~^ ERROR E0616
}
