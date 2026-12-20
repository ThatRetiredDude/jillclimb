//! Only the number of available bindings varies across these first calls.

use crate::generator::data::EXEC;
use crate::generator::{Call, Catalogs, Cell, object, value};

pub(super) fn inputs(catalogs: &Catalogs) -> Vec<Cell> {
    catalogs
        .keys()
        .map(|size| {
            let output = "ready";
            let call = Call::new(
                EXEC,
                object([("cmd", value("demo"))]),
                object([("output", value(output))]),
                1,
            );
            Cell::new(format!("first-call-{size}"), [call]).expect_text(output)
        })
        .collect()
}
