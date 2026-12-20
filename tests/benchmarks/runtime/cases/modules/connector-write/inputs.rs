use crate::generator::data::table;
use crate::generator::{Call, Cell, envelope, object, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [28, 160]
        .map(|n| {
            let args = object([
                ("sheet", value("plan")),
                ("range", value(format!("A1:E{n}"))),
                ("rows", value(table(n))),
            ]);
            let receipt = object([("written", value(n))]);
            let call = Call::new(
                "mcp__sheets__update_cells",
                args,
                envelope(&receipt, true),
                0,
            );
            Cell::new(format!("{family}-{n}"), [call])
        })
        .into()
}
