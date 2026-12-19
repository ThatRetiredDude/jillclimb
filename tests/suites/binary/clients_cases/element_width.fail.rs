//@ check-fail
//@ diagnostic-span: 45..51
use jillclimb_binary::Element;
pub fn load() -> Element { Element::Float16([0; 4]) }
//~^ ERROR E0308
