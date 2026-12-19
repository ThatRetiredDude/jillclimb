//@ check-pass
use jillclimb_regexp_replace::Sequence;
use jillclimb_regexp_replace_native::begin;
pub fn start(plan: Sequence) {
    let _ = begin::<()>(plan);
}
