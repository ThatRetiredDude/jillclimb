//@ check-pass
use jillclimb_substitution::{GroupNumber, Reference};
pub fn reference(n: GroupNumber) -> Reference { Reference::Numbered(n) }
