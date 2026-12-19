//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_extension_charged_bytes::ChargedImport;
pub fn inspect(paid: ChargedImport<'_>) {
    let _ = paid.into_parts(); let _ = paid.into_parts();
    //~^ ERROR E0382
}
