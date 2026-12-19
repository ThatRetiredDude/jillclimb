//@ check-pass
use jillclimb_iterator_record::{Opening,Resume};
pub fn select(next: Resume, open:Opening) -> Resume {
    next
}
