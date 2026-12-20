use crate::generator::{Call, Cell, envelope, object, value};

const ROWS: u32 = 451;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let args = object([
        ("range", value(format!("A1:D{ROWS}"))),
        ("sheet", value("stock")),
    ]);
    let values: Vec<_> = (0..ROWS)
        .map(|i| {
            (
                i,
                format!("zone-{}", i % 16),
                i % 25,
                f64::from(i % 14) + 0.25,
            )
        })
        .collect();
    let sheet = object([("values", value(values))]);
    let call = Call::new("mcp__sheets__read_range", args, envelope(&sheet, true), 0);
    vec![Cell::new(family, [call])]
}
