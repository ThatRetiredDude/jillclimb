use crate::generator::data::{get_note, note};
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let selected = note(21);
    let call = get_note(&selected, 0);
    vec![Cell::new(family, [call]).initial([("current", value(selected.id))])]
}
