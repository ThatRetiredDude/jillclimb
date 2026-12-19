//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_disposal::{List, Mode};
pub fn list() -> List {
    List::new(Mode::Sync).pushed(1)
    //~^ ERROR E0599
}
