use crate::generator::data::notes;
use crate::generator::{Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    // Seed the result of pair-producer so either case can run alone.
    let picked: Vec<_> = notes(0..12)
        .into_iter()
        .filter(|note| note.rank >= 45)
        .collect();
    vec![Cell::new(family, []).initial([("picked", value(picked))])]
}
