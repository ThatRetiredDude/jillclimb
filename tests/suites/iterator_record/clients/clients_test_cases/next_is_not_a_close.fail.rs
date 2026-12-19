//@ check-fail
//@ diagnostic-span: 1..25
use jillclimb_iterator_record::{Resume, Closing};
pub fn select(active: Closing) -> Closing {
    Resume::after_next()
    //~^ ERROR E0308
}
