//@ check-fail
//@ diagnostic-span: 24..46
use jillclimb_regexp_replace::Sequence;
use jillclimb_regexp_replace_native::begin;
pub fn start(plan: Sequence) {
    let _ = begin::<()>(plan.into_parts().0);
    //~^ ERROR E0308
}
