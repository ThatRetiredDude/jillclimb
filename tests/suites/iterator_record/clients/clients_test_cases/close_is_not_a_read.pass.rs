//@ check-pass
use jillclimb_iterator_record::{Closing,Resume};
pub fn select(next: Resume, close:Closing) -> Resume {
    next
}
