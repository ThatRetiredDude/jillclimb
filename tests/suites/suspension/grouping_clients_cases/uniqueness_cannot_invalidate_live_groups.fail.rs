//@ check-fail
//@ diagnostic-span: 5..85
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
use jillclimb_suspension::{ParkedFrames, Slot};
use jillclimb_value::Value;

fn inspect<H: Host, R: Reader>(
    table: &mut ParkedFrames<u32, Vec<Value>, Vec<Slot<u32, Vec<Value>>>>,
    input: &mut Decoder<'_, H, R>,
) {
    let Ok(grouped) = table.group_by(input, |_| None, |_| None, |c| Some(*c)) else { return; };
    let _ = table.group_by(input, |c| Some(*c), |_| None, |_| None); let _ = grouped.grouped_entry(0);
    //~^ ERROR E0499
}
