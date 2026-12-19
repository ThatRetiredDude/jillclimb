//@ check-fail
//@ diagnostic-span: 50..89
use willclimb_snapshot::Checkpoint;
pub fn inspect(saved: &mut Checkpoint) -> bool { saved.scattered = true; saved.scattered }
//~^ ERROR E0594
