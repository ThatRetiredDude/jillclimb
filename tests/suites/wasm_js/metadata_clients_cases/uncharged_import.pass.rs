//@ check-pass
use jillclimb_extension_charged_bytes::ChargedImport;
use willclimb::module::{Import, View};
pub fn inspect<'a>(paid: ChargedImport<'a>, view: &'a View<'a>, raw: &'a Import) {
    let _ = paid.into_parts();
}
