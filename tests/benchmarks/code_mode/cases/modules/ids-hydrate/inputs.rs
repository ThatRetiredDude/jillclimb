use crate::generator::data::{batches, exec, note_id, requests};
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, |n| {
        let ids: Vec<_> = (0..n - 1).map(note_id).collect();
        let index = exec("cat note-ids.json").reply(value(ids).as_str(), 5 * n - 4);
        std::iter::once(index).chain(requests(n - 1))
    })
}
