//@ check-fail
//@ diagnostic-span: 60..79
use jillclimb_substitution::{GroupNumber, Reference};
pub fn reference(n: GroupNumber) -> Reference { Reference::Numbered(n.index()) }
//~^ ERROR E0308
