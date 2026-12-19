//@ check-fail
//@ diagnostic-span: 1..10
use jillclimb_iterator_record::{Closing,Resume};
pub fn select(next: Resume, close:Closing) -> Resume {
    close
    //~^ ERROR E0308
}
