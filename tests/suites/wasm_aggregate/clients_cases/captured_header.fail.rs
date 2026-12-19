//@ check-fail
//@ diagnostic-span: 5..28
use willclimb_task::CapturedRecord;
pub fn inspect<R: Copy>(row: CapturedRecord<'_, R>, other: &mut R) {
    *row.header() = *other;
    //~^ ERROR E0594
    let _ = (other, row.values());
}
