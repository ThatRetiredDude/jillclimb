use crate::generator::data::SEARCH;
use crate::generator::{Call, Cell, array, object, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let args = object([("query", value("atlas")), ("limit", value(10))]);
    let message = object([
        ("type", value("text")),
        ("text", value("No matching shelf.")),
    ]);
    let result = object([("content", array([message])), ("isError", value(true))]);
    let call = Call::new(SEARCH, args, result, 0);
    vec![Cell::new(family, [call])]
}
