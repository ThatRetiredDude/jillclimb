use crate::generator::Cell;
use crate::generator::data::{batches, symbols};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, |n| (0..n).map(symbols))
}
