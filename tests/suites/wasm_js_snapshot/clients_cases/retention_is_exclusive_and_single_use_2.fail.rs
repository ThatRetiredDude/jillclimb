//@ check-fail
//@ diagnostic-span: 5..45
use willclimb::{Store, Host, Error};
pub async fn retain<H: Host>(s: &mut Store<'_, H>, payer: &willclimb::BridgePayer) -> Result<(), Error> {
    let _ = willclimb::BridgePayer::new(s)?;
    //~^ ERROR E0599
    let pending = s.admit_retention(payer, 1, 1).await?;
    pending.publish(|| Ok(()))
}
