//@ check-fail
//@ diagnostic-span: 5..58
use willclimb_task::RecordCell;
pub const fn bottom() -> RecordCell {
    RecordCell::NullOnly(willclimb::Reference::Extern(1))
    //~^ ERROR E0618
}
