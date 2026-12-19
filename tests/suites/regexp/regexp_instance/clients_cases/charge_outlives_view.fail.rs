//@ check-fail
//@ diagnostic-span: 5..50
use jillclimb_regexp_host::{PatternAccess, PatternSlot, PatternStorage};
pub fn borrow(host: &impl PatternAccess, mut storage: PatternStorage<Vec<PatternSlot>>) {
    let (slots, _) = storage.view(host).unwrap();
    drop(storage.release()); let _ = slots.len();
    //~^ ERROR E0505
}
