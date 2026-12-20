use crate::generator::data::notes;
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, []).initial([("hits", value(notes(0..150)))])]
}
