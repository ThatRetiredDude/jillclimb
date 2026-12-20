use crate::generator::data::{SEARCH, notes};
use crate::generator::{Call, Cell, envelope, object, value};

const LIMIT: usize = 25;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let args = object([
        ("query", value("shelf")),
        ("limit", value(LIMIT)),
        ("sort", value("recent")),
        (
            "fields",
            value(["title", "owner", "tags", "rank", "summary"]),
        ),
    ]);
    let page = object([("hits", value(notes(0..LIMIT))), ("next", value("p2"))]);
    let call = Call::new(SEARCH, args, envelope(&page, true), 0);
    vec![Cell::new(family, [call])]
}
