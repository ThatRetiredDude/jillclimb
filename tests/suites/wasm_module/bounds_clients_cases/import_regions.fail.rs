//@ check-fail
//@ diagnostic-span: 32..42
use climb_byte_location::AlignedLocation;
use willclimb::module::{Export, Import};
pub fn links(links: AlignedLocation<Import>, _names: AlignedLocation<Export>)
    -> AlignedLocation<Import> { _names }
    //~^ ERROR E0308
