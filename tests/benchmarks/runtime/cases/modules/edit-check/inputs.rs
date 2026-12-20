use crate::generator::Cell;
use crate::generator::data::{BATCH_SIZES, commands, patch};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    BATCH_SIZES
        .map(|n| {
            let calls = std::iter::once(patch(0)).chain(commands(n - 1));
            Cell::new(format!("{family}-{n}"), calls).skip_first_call()
        })
        .into()
}
