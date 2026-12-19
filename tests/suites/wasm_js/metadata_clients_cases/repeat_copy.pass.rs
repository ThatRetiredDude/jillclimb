//@ check-pass
use jillclimb_extension_metadata::ChargedBytes;
use climb_buffer_bytes::LocalWrite;
pub fn transfer<H: willclimb::Host>(bytes: ChargedBytes<'_, '_, H>, dst: LocalWrite<'_>, other: LocalWrite<'_>) {
    let _ = bytes.copy_to(dst);
}
