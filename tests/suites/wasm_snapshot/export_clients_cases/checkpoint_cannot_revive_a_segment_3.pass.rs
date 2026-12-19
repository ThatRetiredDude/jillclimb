//@ check-pass
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> bool { saved.scattered }
