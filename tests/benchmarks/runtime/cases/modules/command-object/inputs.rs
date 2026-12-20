use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let call = exec("git diff --stat && git diff --check")
        .workdir(PROJECT)
        .yield_time_ms(1000)
        .max_output_tokens(1200)
        .reply(
            " src/filter.ts |  4 +++-\n 1 file changed, 3 insertions(+), 1 deletion(-)\n",
            26,
        );
    vec![Cell::new(family, [call])]
}
