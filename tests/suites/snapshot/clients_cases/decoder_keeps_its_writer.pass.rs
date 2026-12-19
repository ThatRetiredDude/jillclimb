//@ check-pass
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
pub fn same<H: Host, R: Reader>(a: &mut Decoder<'_, H, R>, b: &Decoder<'_, H, R>) -> bool {
    a.legacy_storage() == b.legacy_storage()
}
