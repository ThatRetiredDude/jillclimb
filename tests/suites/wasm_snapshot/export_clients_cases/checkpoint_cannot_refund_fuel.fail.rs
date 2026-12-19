//@ check-fail
//@ diagnostic-span: 51..77
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> usize { saved.fuel = 0; saved.fuel }
//~^ ERROR E0594
