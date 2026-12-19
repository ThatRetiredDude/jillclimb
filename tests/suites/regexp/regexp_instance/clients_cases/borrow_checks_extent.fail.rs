//@ check-fail
//@ diagnostic-span: 13..29
use jillclimb_regexp_host::{PatternAccess, PatternSlot, PatternStorage};
pub fn borrow(host: &impl PatternAccess, mut storage: PatternStorage<Vec<PatternSlot>>) {
    let _ = storage.as_mut();
    //~^ ERROR E0599
}
