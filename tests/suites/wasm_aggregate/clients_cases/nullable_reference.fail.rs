//@ check-fail
//@ diagnostic-span: 26..52
use willclimb_task::RecordCell;

pub fn issue() -> RecordCell {
    RecordCell::Nullable(willclimb::Reference::Null)
    //~^ ERROR E0308
}
