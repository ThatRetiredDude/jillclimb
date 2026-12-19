//@ check-fail
//@ diagnostic-span: 1..9
use jillclimb_iterator_record::{Opening,Resume};
pub fn select(next: Resume, open:Opening) -> Resume {
    open
    //~^ ERROR E0308
}
