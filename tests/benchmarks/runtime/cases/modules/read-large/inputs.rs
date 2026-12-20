use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec, routes};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("rg -n 'route|lane' src/ | head -415")
        .workdir(PROJECT)
        .max_output_tokens(14_000)
        .reply(routes(0..415), 9345);
    vec![Cell::new(family, [call])]
}
