//@ check-pass
use jillclimb_heap_storage::{Storage, Metered};
pub fn install<B>(slots: Metered<B>, raw: B) -> Metered<B> {
    let uncharged = Storage::accepted(raw, 1);
    (slots, uncharged).0
}
