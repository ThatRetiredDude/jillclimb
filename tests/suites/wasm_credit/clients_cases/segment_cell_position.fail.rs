//@ check-fail
//@ diagnostic-span: 47..98
use willclimb_task::ElementCell;
pub fn copy(cell: ElementCell) -> ElementCell { let mut moved = cell; moved.position = 0; moved }
//~^ ERROR E0616
