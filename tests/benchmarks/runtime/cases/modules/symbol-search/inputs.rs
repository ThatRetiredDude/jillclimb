use crate::generator::Cell;
use crate::generator::data::symbols;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, [symbols(0)])]
}
