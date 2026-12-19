//@ check-fail
//@ diagnostic-span: 9..29
use jillclimb_jobs::{JobHost, Restore};
use jillclimb_snapshot::{Decoder, Reader};
use jillclimb_value::ObjectId;
pub fn save<H: JobHost, R: Reader>(
    staged: &mut Restore<'_, H>, input: &mut Decoder<'_, H, R>, id: ObjectId,
) {
    let mut saved = None;
    let _ = staged.read_requests(input, id, |_, result| {
        saved = Some(result);
        //~^ ERROR E0521
        Ok(())
    });
}
