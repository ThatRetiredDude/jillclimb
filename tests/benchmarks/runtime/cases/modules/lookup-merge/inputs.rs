use crate::generator::Cell;
use crate::generator::data::{batches, lookups};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, lookups)
}
