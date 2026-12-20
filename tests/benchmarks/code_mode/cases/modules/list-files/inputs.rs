use std::fmt::Write as _;

use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let mut output = String::new();
    for i in 0..80 {
        writeln!(output, "src/lib/part-{i}.ts").unwrap();
    }
    let call = exec("rg --files src | sort | head -80")
        .max_output_tokens(2400)
        .workdir(PROJECT)
        .reply(output, 640);
    vec![Cell::new(family, [call])]
}
