//@ check-fail
//@ diagnostic-span: 5..23
use willclimb::module::Instruction;
use willclimb_stack::Fetched;
pub fn change(mut site: Fetched, _other: Instruction) {
    site.ins = _other;
    //~^ ERROR E0616
}
