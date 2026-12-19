//@ check-fail
//@ diagnostic-span: 5..60
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
pub fn same<H: Host, R: Reader>(a: &mut Decoder<'_, H, R>, b: &Decoder<'_, H, R>) -> bool {
    a.program_writer = b.program_writer; a.legacy_storage() == b.legacy_storage()
    //~^ ERROR E0616
    //~| ERROR E0616
}
