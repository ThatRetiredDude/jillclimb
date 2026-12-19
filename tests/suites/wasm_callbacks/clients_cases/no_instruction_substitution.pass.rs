//@ check-pass
use willclimb::module::Instruction;
use willclimb_stack::Fetched;
pub fn change(mut site: Fetched, _other: Instruction) {
    let _ = &mut site;
}
