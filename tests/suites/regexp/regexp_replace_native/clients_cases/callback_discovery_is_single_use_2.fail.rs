//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_regexp_replace::Sequence;
use jillclimb_regexp_replace_native::begin;
pub fn start(plan: Sequence) {
    let _ = begin::<()>(plan); let _ = begin::<()>(plan);
    //~^ ERROR E0382
}
