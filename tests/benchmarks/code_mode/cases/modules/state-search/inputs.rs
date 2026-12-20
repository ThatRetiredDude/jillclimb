use crate::generator::data::routes;
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, []).initial([("last", value(routes(0..225)))])]
}
