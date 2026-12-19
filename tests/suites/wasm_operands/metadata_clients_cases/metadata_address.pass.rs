//@ check-pass
use jillclimb_extension_operands::table_type;
use willclimb::{Host, Store, TableEntry};
pub fn query<H: Host>(s: &Store<'_, H>, t: TableEntry) {
    let _ = table_type(s, t);
}
