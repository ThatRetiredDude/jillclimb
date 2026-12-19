//@ check-fail
//@ diagnostic-span: 32..43
use climb_byte_location::AlignedLocation;
use willclimb::module::{Export, Func};
pub fn names(names: AlignedLocation<Export>, _bodies: AlignedLocation<Func>)
    -> AlignedLocation<Export> { _bodies }
    //~^ ERROR E0308
