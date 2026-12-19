//@ check-fail
//@ diagnostic-span: 32..35
use willclimb::{Host, ParseError};
use willclimb_sections::{Funding, Meter, Rows};
pub async fn place<H: Host, F: Funding>(
    rows: &mut Rows<'_, H, Option<u32>>, meter: &mut Meter<'_, H, F>
) -> Result<(), ParseError> {
    rows.place(meter, |old| Ok(old)).await
    //~^ ERROR E0308
}
