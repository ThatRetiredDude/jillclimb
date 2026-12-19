//@ check-pass
use jillclimb_intl_legacy::Step;

pub fn pending(step: Step) -> bool {
    matches!(step, Step::Invoke(_))
}
