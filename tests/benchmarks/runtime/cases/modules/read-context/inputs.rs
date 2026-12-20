use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec, routes};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("rg -n 'route|lane' src/ && sed -n '1,110p' src/cache.ts")
        .workdir(PROJECT)
        .max_output_tokens(4000)
        .yield_time_ms(1000)
        .reply(routes(0..16), 352);
    vec![Cell::new(family, [call])]
}
