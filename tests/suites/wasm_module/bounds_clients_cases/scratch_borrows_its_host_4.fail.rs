//@ check-fail
//@ diagnostic-span: 5..71
use willclimb::{Host, Limits, ParseError};
use willclimb_sections::{Funding, Meter, Rows};
pub fn scratch<'a, H: Host, F: Funding>(
    host: &'a H, limits: &'a mut Limits, grants: &'a mut F, _local: H,
) -> Result<Rows<'a, H, u8>, ParseError> {
    let meter = Meter::new(host, limits, grants);
    let rows = Rows::new(&meter)?; let _other = &mut *limits; Ok(rows)
    //~^ ERROR E0499
}
