use crate::generator::Cell;
use crate::generator::data::{BATCH_SIZES, commands, symbols};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    BATCH_SIZES
        .map(|n| {
            let calls = std::iter::once(symbols(0)).chain(commands(n - 1));
            Cell::new(format!("{family}-{n}"), calls).skip_first_call()
        })
        .into()
}
