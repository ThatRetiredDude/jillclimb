//@ check-pass
use climb_byte_location::AlignedLocation;
use willclimb::module::{Export, Global};
pub fn globals(rows: AlignedLocation<Global>, _names: AlignedLocation<Export>)
    -> AlignedLocation<Global> { rows }
