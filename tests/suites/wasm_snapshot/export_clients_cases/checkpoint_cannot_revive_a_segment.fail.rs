//@ check-fail
//@ diagnostic-span: 51..87
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> usize { saved.unretired = 1; saved.unretired }
//~^ ERROR E0594
