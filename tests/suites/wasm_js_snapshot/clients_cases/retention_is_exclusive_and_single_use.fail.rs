//@ check-fail
//@ diagnostic-span: 21..42
use willclimb::{Store, Host, Error};
pub async fn retain<H: Host>(s: &mut Store<'_, H>, payer: &willclimb::BridgePayer) -> Result<(), Error> {
    s.charge(1).await?;
    let pending = s.admit_retention(1, 1).await?;
    //~^ ERROR E0061
    pending.publish(|| Ok(()))
}
