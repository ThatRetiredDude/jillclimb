//@ check-fail
//@ diagnostic-span: 5..49
use willclimb::{Store, Host, Error};
pub async fn retain<H: Host>(s: &mut Store<'_, H>, payer: &willclimb::BridgePayer) -> Result<(), Error> {
    s.charge(1).await?;
    let pending = s.admit_retention(payer, 1, 1).await?;
    pending.publish(|| Ok(()))?; pending.publish(|| Ok(()))
    //~^ ERROR E0382
}
