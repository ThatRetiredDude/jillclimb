//@ check-fail
//@ diagnostic-span: 5..45
use jillclimb_policy::{Account, Host};
use jillclimb_snapshot::{Decoder, Reader};
pub fn check<H: Host, R: Reader>(d: &mut Decoder<'_, H, R>, payer: Account) -> bool {
    d.receiver = payer; d.is_receiver(payer)
    //~^ ERROR E0616
}
