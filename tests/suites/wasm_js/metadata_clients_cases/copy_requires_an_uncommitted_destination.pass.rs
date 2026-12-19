//@ check-pass
use jillclimb_extension_metadata::ChargedBytes;
pub fn transfer<H: willclimb::Host>(bytes: ChargedBytes<'_, '_, H>, dst: climb_buffer_bytes::LocalWrite<'_>) {
    let _ = bytes.copy_to(dst);
}
