use crate::generator::Cell;
use crate::generator::data::exec;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("git status --short").reply(" M src/cache.ts\n?? test/lane.ts\n", 11);
    vec![Cell::new(family, [call])]
}
