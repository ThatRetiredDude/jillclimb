//@ check-fail
//@ diagnostic-span: 22..35
use willclimb::{CallEntry, Operand, Suspension, TableEntry, TagEntry};
pub fn check(call: CallEntry, table: TableEntry, tag: TagEntry, ticket: &Suspension) {
    let _ = Operand::TableElement(table);
    let _ = Operand::Parameter(tag, 0);
    //~^ ERROR E0308
    let _ = Operand::Payload(tag, 0);
    let _ = Operand::CallbackResult(ticket, 0);
}
