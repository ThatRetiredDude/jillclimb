//@ check-fail
//@ diagnostic-span: 5..67
use willclimb::{Host, Limits, ParseError};
use willclimb_sections::{Funding, Meter, Rows};
pub fn scratch<'a, H: Host, F: Funding>(
    host: &'a H, limits: &'a mut Limits, grants: &'a mut F, _local: H,
) -> Result<Rows<'a, H, u8>, ParseError> {
    let meter = Meter::new(host, limits, grants);
    let mut meter = meter; meter.host = &_local; Rows::new(&meter)
    //~^ ERROR E0616
}
