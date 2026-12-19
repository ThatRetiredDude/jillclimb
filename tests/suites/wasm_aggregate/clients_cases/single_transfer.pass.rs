//@ check-pass
use willclimb_task::{BranchLabel, Error, Frame, Frames, Host, Labels, Transfer};
pub fn go<H: Host, T: BranchLabel>(
    transfer: Transfer<'_, '_, H>, frames: &mut Frames<H>, frame: Frame, labels: &mut Labels<H,T>,
) -> Result<(), Error> {
    transfer.jump(frames, frame, 1, labels, 0)?;
    Ok(())
}
