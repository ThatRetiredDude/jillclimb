//@ check-pass
use willclimb_task::{Activation, BranchLabel, Error, Frame, Host};
pub async fn enter<H: Host, T: BranchLabel>(
    entry: Activation<'_, '_, H, T>, frame: Frame, label: T,
) -> Result<(), Error> {
    entry.enter(frame, label).await?;
    Ok(())
}
