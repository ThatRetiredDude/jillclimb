//! Shared inputs for synthetic tool calls.

mod library;
mod shell;

use serde::Serialize;

use crate::generator::{Call, Cell, object, value};

pub use library::{GET, SEARCH, get_note, lookups, note, note_id, notes, requests, text_search};
pub use shell::{EXEC, PROJECT, commands, exec, log, poll, routes};

pub const BATCH_SIZES: [usize; 4] = [2, 3, 4, 10];

#[derive(Serialize)]
pub struct Empty {}

#[derive(Serialize)]
struct Symbol {
    line: usize,
    name: String,
    kind: &'static str,
}

#[derive(Serialize)]
pub struct LineItem {
    row: usize,
    region: String,
    units: usize,
    price: usize,
    sku: String,
}

pub fn batches<I>(family: &str, calls: impl Fn(usize) -> I) -> Vec<Cell>
where
    I: IntoIterator<Item = Call>,
{
    BATCH_SIZES
        .map(|n| Cell::new(format!("{family}-{n}"), calls(n)))
        .into()
}

pub fn patch(i: usize) -> Call {
    let n = 2 * i;
    let patch = format!(
        "*** Begin Patch\n*** Add File: src/lane{i}.ts\n+export const lane{i} = {n};\n*** End Patch\n"
    );
    Call::new("apply_patch", value(patch), value(Empty {}), 0)
}

pub fn symbols(i: usize) -> Call {
    let entries: Vec<_> = (0..15 + i)
        .map(|j| Symbol {
            line: 3 * j + 1,
            name: format!("entry_{j}"),
            kind: "value",
        })
        .collect();
    let args = object([
        ("path", value(format!("src/lane{i}.ts"))),
        ("scope", value("exports")),
    ]);
    Call::new(
        "lookup_symbol",
        args,
        object([("symbols", value(entries))]),
        i % 3,
    )
}

pub fn table(n: usize) -> Vec<LineItem> {
    (0..n)
        .map(|row| LineItem {
            row,
            region: format!("Zone {}", row % 7),
            units: 1 + 7 * row % 13,
            price: 1 + 6 * row % 17,
            sku: format!("item-{:04}", row % 79),
        })
        .collect()
}
