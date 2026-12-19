//@ check-fail
//@ diagnostic-span: 31..66
use jillclimb_extension_definitions::{Definition, Element};
use willclimb::module::TableBounds;
pub fn table(bounds: TableBounds, code: u8) {
    let element = Element::parse(code).unwrap();
    let _ = Definition::Table { element: element.code(), bounds };
    //~^ ERROR E0308
}
