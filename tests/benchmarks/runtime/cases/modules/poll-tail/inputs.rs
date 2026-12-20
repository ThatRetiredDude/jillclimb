use crate::generator::Cell;
use crate::generator::data::{log, poll};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = poll(305)
        .yield_time_ms(4000)
        .exit_code(1)
        .reply(log(155), 2086);
    vec![Cell::new(family, [call])]
}
