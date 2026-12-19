//@ check-fail
//@ diagnostic-span: 22..38
use willclimb::{CallEntry, Operand, Suspension, TableEntry, TagEntry};
pub fn check(call: CallEntry, table: TableEntry, tag: TagEntry, ticket: &Suspension) {
    let _ = Operand::TableElement(table);
    let _ = Operand::Parameter(call, 0);
    let _ = Operand::Payload(tag, 0);
    let _ = Operand::CallbackResult(0, 0);
    //~^ ERROR E0308
}
