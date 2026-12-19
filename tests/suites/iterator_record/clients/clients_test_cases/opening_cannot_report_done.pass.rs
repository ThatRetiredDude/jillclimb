//@ check-pass
use jillclimb_iterator_record::{Acquisition,Record,Progress};
pub fn result(record:Record) -> Acquisition {
    Acquisition::Opened(record)
}
