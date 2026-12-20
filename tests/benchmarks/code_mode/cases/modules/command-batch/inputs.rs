use crate::generator::Cell;
use crate::generator::data::{batches, commands};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    batches(family, commands)
}
