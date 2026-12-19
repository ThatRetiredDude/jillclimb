//@ check-fail
//@ diagnostic-span: 23..27
use willclimb::module::Type;
pub fn assign(row: &mut Type) {
    row.group_bytes = 0u32;
    //~^ ERROR E0308
}
