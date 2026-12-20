use crate::generator::Cell;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [32, 192, 768]
        .map(|n| Cell::new(format!("{family}-{n}"), []))
        .into()
}
