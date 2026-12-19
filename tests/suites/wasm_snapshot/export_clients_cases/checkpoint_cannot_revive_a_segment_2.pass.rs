//@ check-pass
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> u64 { saved.segment_positions }
