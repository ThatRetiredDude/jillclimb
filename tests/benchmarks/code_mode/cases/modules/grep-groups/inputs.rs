use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec, routes};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("rg -n 'route' src")
        .workdir(PROJECT)
        .max_output_tokens(6000)
        .reply(routes(0..148), 3256);
    vec![Cell::new(family, [call])]
}
