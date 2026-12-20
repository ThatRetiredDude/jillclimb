use crate::generator::data::{note_id, requests};
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [1, 4, 16, 64]
        .map(|n| {
            let ids: Vec<_> = (0..n).map(note_id).collect();
            Cell::new(format!("{family}-{n}"), requests(n)).initial([("ids", value(ids))])
        })
        .into()
}
