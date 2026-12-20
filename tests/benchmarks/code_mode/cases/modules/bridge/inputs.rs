use crate::generator::Cell;
use crate::generator::data::{exec, routes};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [(16, 352), (1024, 23_376), (16_384, 392_016)]
        .map(|(lines, tokens)| {
            let call = exec("cat index.txt").reply(routes(0..lines), tokens);
            Cell::new(format!("{family}-{lines}"), [call])
        })
        .into()
}
