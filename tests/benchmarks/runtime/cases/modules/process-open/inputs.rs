use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("npm test -- --runInBand")
        .yield_time_ms(500)
        .workdir(PROJECT)
        .session_id(305)
        .reply("Starting 420 tests\n", 5);
    vec![Cell::new(family, [call])]
}
