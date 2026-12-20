use crate::generator::Cell;
use crate::generator::data::{BATCH_SIZES, patch};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    BATCH_SIZES
        .map(|n| Cell::new(format!("{family}-{n}"), (0..n).map(patch)).width(1))
        .into()
}
