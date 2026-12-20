// Consecutive pages share one record. The guest follows each cursor in turn.
use crate::generator::data::{BATCH_SIZES, SEARCH, notes};
use crate::generator::{Call, Cell, envelope, object, value};

const LIMIT: usize = 8;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    BATCH_SIZES
        .map(|n| {
            let pages = (0..n).map(|i| {
                let args = object([("cursor", value(i.to_string())), ("limit", value(LIMIT))]);
                let next = (i + 1 < n).then(|| (i + 1).to_string());
                let start = i * (LIMIT - 1);
                let page = object([
                    ("hits", value(notes(start..start + LIMIT))),
                    ("next", value(next)),
                ]);
                Call::new(SEARCH, args, envelope(&page, true), 1)
            });
            Cell::new(format!("{family}-{n}"), pages).width(1)
        })
        .into()
}
