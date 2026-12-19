//@ check-pass
use jillclimb_heap::Keys;
pub fn advance(saved: &mut Keys, other: Keys) {
    saved.rewind();
}
