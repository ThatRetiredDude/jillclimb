use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec, log};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("npm run test -- --reporter=verbose")
        .workdir(PROJECT)
        .yield_time_ms(1000)
        .max_output_tokens(3500)
        .exit_code(1)
        .reply(log(120), 1614);
    vec![Cell::new(family, [call])]
}
