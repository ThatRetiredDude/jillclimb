//@ check-pass
use willclimb_task::CapturedRecord;
pub fn inspect<R: Copy>(row: CapturedRecord<'_, R>, other: &mut R) {
    *other = *row.header();
    let _ = (other, row.values());
}
