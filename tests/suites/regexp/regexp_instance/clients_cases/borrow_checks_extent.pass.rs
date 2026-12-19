//@ check-pass
use jillclimb_regexp_host::{PatternAccess, PatternSlot, PatternStorage};
pub fn borrow(host: &impl PatternAccess, mut storage: PatternStorage<Vec<PatternSlot>>) {
    let _ = storage.view(host);
}
