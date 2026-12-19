//@ check-fail
//@ diagnostic-span: 5..35
use willclimb_task::{BranchLabel, Error, Frame, Frames, Host, Labels, Transfer};
pub fn go<H: Host, T: BranchLabel>(
    transfer: Transfer<'_, '_, H>, frames: &mut Frames<H>, frame: Frame, labels: &mut Labels<H,T>,
) -> Result<(), Error> {
    transfer.leave(frames, frame)?;
    //~^ ERROR E0061
    Ok(())
}
