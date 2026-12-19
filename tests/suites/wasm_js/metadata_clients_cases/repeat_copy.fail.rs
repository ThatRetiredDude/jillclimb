//@ check-fail
//@ diagnostic-span: 5..62
use jillclimb_extension_metadata::ChargedBytes;
use climb_buffer_bytes::LocalWrite;
pub fn transfer<H: willclimb::Host>(bytes: ChargedBytes<'_, '_, H>, dst: LocalWrite<'_>, other: LocalWrite<'_>) {
    let _ = bytes.copy_to(dst); let _ = bytes.copy_to(other);
    //~^ ERROR E0382
}
