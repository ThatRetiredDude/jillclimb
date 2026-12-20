use crate::generator::Cell;
use crate::generator::data::text_search;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    vec![Cell::new(family, [text_search("lighting", 0..6)])]
}
