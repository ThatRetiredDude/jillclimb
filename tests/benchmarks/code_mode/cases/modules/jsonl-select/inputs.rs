use crate::generator::data::{exec, notes};
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let lines: Vec<_> = notes(2..112)
        .into_iter()
        .map(|note| value(note).to_string())
        .collect();
    let call = exec("cat build/index.jsonl")
        .max_output_tokens(15_000)
        .reply(lines.join("\n"), 6449);
    vec![Cell::new(family, [call])]
}
