use crate::generator::Cell;
use crate::generator::data::{get_note, note};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, [get_note(&note(3), 0)])]
}
