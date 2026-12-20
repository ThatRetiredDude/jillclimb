use crate::generator::Cell;
use crate::generator::data::{log, poll};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = poll(305)
        .yield_time_ms(1000)
        .max_output_tokens(3500)
        .reply(log(9), 127);
    vec![Cell::new(family, [call])]
}
