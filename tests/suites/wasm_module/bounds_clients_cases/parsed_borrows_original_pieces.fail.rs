//@ check-fail
//@ diagnostic-span: 5..33
use willclimb::Storage;
use willclimb_sections::{Funding, Layout, Meter, Parsed};
pub async fn read<H: Storage, F: Funding>(
    meter: &mut Meter<'_, H, F>, parts: &mut [&[u8]; 2], layout: &Layout,
) {
    let image = Parsed::read(meter, parts, layout).await;
    parts[1] = &[]; drop(image);
    //~^ ERROR E0506
}
