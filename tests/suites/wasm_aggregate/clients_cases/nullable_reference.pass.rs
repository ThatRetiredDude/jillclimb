//@ check-pass
use willclimb_task::RecordCell;

pub fn issue() -> RecordCell {
    RecordCell::Nullable(willclimb_task::NullableRef::NullExtern)
}
