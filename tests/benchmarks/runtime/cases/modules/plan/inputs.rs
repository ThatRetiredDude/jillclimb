use serde::Serialize;

use crate::generator::data::Empty;
use crate::generator::{Call, Cell, object, value};

#[derive(Serialize)]
struct Step {
    step: &'static str,
    status: &'static str,
}

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let plan = [
        Step {
            step: "Inspect inputs",
            status: "completed",
        },
        Step {
            step: "Check routes",
            status: "in_progress",
        },
        Step {
            step: "Summarize",
            status: "pending",
        },
    ];
    let args = object([("plan", value(plan))]);
    let call = Call::new("update_plan", args, value(Empty {}), 0);
    vec![Cell::new(family, [call])]
}
