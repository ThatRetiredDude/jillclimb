//@ check-fail
//@ diagnostic-span: 13..50
use jillclimb_extension_charged_bytes::ChargedImport;
use willclimb::module::{Import, View};
pub fn inspect<'a>(paid: ChargedImport<'a>, view: &'a View<'a>, raw: &'a Import) {
    let _ = ChargedImport(view, raw).into_parts();
    //~^ ERROR E0423
}
