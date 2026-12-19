//@ check-fail
//@ diagnostic-span: 20..32
use jillclimb_intl_legacy::Step;

pub fn pending(step: Step) -> bool {
    matches!(step, Step::Define(_))
    //~^ ERROR E0599
}
