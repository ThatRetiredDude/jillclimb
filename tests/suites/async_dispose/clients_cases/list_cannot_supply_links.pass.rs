//@ check-pass
use jillclimb_disposal::{List, Mode};
pub fn list() -> List {
    List::new(Mode::Sync)
}
