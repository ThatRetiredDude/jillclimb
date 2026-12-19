//@ check-pass
use jillclimb_policy::{Account, Host};
use jillclimb_snapshot::{Decoder, Reader};
pub fn check<H: Host, R: Reader>(d: &mut Decoder<'_, H, R>, payer: Account) -> bool {
    d.is_receiver(payer)
}
