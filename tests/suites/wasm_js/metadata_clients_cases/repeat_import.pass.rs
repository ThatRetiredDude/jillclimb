//@ check-pass
use jillclimb_extension_charged_bytes::ChargedImport;
pub fn inspect(paid: ChargedImport<'_>) {
    let _ = paid.into_parts();
}
