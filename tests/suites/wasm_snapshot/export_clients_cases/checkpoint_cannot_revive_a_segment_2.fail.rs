//@ check-fail
//@ diagnostic-span: 49..101
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> u64 { saved.segment_positions = 1; saved.segment_positions }
//~^ ERROR E0594
