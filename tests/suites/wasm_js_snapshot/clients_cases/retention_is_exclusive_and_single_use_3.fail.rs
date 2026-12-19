//@ check-fail
//@ diagnostic-span: 7..19
use willclimb::{Store, Host, Error};
pub async fn retain<H: Host>(s: &mut Store<'_, H>, payer: &willclimb::BridgePayer) -> Result<(), Error> {
    s.charge(1, 1).await?;
    //~^ ERROR E0061
    let pending = s.admit_retention(payer, 1, 1).await?;
    pending.publish(|| Ok(()))
}
