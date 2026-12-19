//@ check-fail
//@ diagnostic-span: 5..20
use willclimb::Value;
use willclimb_task::{Error, Host, Records};
pub fn read<H: Host, R: willclimb_task::RecordHeader>(
    task: &willclimb_task::Task<'_, H>, records: &mut Records<H, R>,
) -> Result<Value, Error> {
    records.cell(0)
    //~^ ERROR E0061
}
