//@ check-fail
//@ diagnostic-span: 5..19
use jillclimb_iterator_record::{Acquisition,Record,Progress};
pub fn result(record:Record) -> Acquisition {
    Progress::Done
    //~^ ERROR E0308
}
