//@ check-fail
//@ diagnostic-span: 5..22
use jillclimb_bytecode::Program;
pub fn borrow(original: &Program<Vec<u8>>, _local: Program<Vec<u8>>) -> Option<Program<&[u8]>> {
    _local.borrowed()
    //~^ ERROR E0515
}
