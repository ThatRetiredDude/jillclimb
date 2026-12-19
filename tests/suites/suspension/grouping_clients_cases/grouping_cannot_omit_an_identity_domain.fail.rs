//@ check-fail
//@ diagnostic-span: 29..53
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Reader};
use jillclimb_suspension::{ParkedFrames, Slot};
use jillclimb_value::Value;

fn inspect<H: Host, R: Reader>(
    table: &mut ParkedFrames<u32, Vec<Value>, Vec<Slot<u32, Vec<Value>>>>,
    input: &mut Decoder<'_, H, R>,
) {
    let Ok(grouped) = table.group_by(input, |_| None, |c| Some(*c)) else { return; };
    //~^ ERROR E0061
    let _ = grouped.grouped_entry(0);
}
