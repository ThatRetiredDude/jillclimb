use crate::generator::Cell;
use crate::generator::data::commands;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [2, 3, 4]
        .map(|n| Cell::new(format!("{family}-{n}"), commands(n)))
        .into()
}
