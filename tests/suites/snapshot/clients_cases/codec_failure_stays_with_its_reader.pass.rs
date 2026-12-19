//@ check-pass
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
pub fn read<H: Host, R: Reader>(a: &mut Decoder<'_, H, R>, b: &mut Decoder<'_, H, R>) {
    let _ = a.fields(|first| {
        let _ = first.u8();
        let _ = b.fields(|second| {
            second.u8()
        });
        Ok(())
    });
}
