//@ check-pass
use willclimb::Storage;
use willclimb_sections::{Funding, Layout, Meter};
use willclimb_validation::Validated;
pub async fn read<H: Storage, F: Funding>(
    meter: Meter<'_, H, F>, bytes: &[u8], layout: &Layout,
) {
    let _ = Validated::<H>::read(meter, &[bytes], layout).await;
}
