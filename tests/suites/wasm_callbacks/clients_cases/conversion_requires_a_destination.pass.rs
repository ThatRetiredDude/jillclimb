//@ check-pass
use willclimb::{CallEntry, Operand, Suspension, TableEntry, TagEntry};
pub fn check(call: CallEntry, table: TableEntry, tag: TagEntry, ticket: &Suspension) {
    let _ = Operand::TableElement(table);
    let _ = Operand::Parameter(call, 0);
    let _ = Operand::Payload(tag, 0);
    let _ = Operand::CallbackResult(ticket, 0);
}
