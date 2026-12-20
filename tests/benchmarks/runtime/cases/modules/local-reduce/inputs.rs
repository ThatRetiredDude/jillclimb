use crate::generator::data::table;
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, []).initial([("table", value(table(240)))])]
}
