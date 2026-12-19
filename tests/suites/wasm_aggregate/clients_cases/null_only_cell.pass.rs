//@ check-pass
use willclimb_task::RecordCell;
pub const fn bottom() -> RecordCell {
    RecordCell::NullOnly
}
