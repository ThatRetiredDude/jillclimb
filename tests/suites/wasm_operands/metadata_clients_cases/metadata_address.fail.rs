//@ check-fail
//@ diagnostic-span: 13..64
use jillclimb_extension_operands::table_type;
use willclimb::{Host, Store, TableEntry};
pub fn query<H: Host>(s: &Store<'_, H>, t: TableEntry) {
    let _ = table_type(s, willclimb::GlobalAddr(t.address().0));
    //~^ ERROR E0308
}
