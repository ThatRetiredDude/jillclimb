use crate::generator::data::{EXEC, Empty};
use crate::generator::{Call, Cell, object, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let args = object([("cmd", value("cat sandbox/absent.txt"))]);
    let call = Call::new(EXEC, args, value(Empty {}), 0).reject("fixture: location unavailable");
    vec![Cell::new(family, [call])]
}
