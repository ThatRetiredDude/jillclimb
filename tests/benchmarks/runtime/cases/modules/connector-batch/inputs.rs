use crate::generator::Cell;
use crate::generator::data::{batches, requests};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, requests)
}
