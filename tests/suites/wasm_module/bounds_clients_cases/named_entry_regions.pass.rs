//@ check-pass
use climb_byte_location::AlignedLocation;
use willclimb::module::{Export, Func};
pub fn names(names: AlignedLocation<Export>, _bodies: AlignedLocation<Func>)
    -> AlignedLocation<Export> { names }
