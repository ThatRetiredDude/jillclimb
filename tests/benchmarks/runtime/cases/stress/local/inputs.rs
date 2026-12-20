//! Run the same aggregation with rows embedded in the source or loaded from storage.

use std::cmp::Reverse;

use crate::generator::{Catalogs, Cell, value};

const REGIONS: usize = 16;
const ORDERS: usize = 320;
const QUANTITIES: usize = 57;

pub(super) fn inputs(_: &Catalogs) -> Vec<Cell> {
    let rows: Vec<_> = (0..ORDERS)
        .map(|i| (i % REGIONS, i % QUANTITIES, format!("order-{i}")))
        .collect();
    let mut sums = [0; REGIONS];
    for (region, quantity, _) in &rows {
        sums[*region] += quantity;
    }
    let mut totals: Vec<_> = sums.into_iter().enumerate().collect();
    totals.sort_unstable_by_key(|&(region, quantity)| (Reverse(quantity), region));
    let answer = value(totals);
    let rows = value(rows);
    vec![
        Cell::new("local-literal", [])
            .var("rows", rows.as_str())
            .expect_text(answer.as_str()),
        Cell::new("local-load", [])
            .var("rows", r#"load("rows")"#)
            .initial([("rows", rows)])
            .expect_text(answer.as_str()),
    ]
}
