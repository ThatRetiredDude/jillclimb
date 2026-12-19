//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb_heap::Keys;
pub fn advance(saved: &mut Keys, other: Keys) {
    saved.frame.start = 0;
    //~^ ERROR E0616
}
