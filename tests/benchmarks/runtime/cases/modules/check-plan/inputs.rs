use serde::Serialize;

use crate::generator::{Call, Cell, array, object, value};

const STRATEGIES: [&str; 3] = ["drop", "prefer", "keep"];

#[derive(Serialize)]
struct Change {
    group: usize,
    limit: usize,
    strategy: &'static str,
    active: bool,
}

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [4, 18, 46, 108]
        .map(|n| {
            let changes: Vec<_> = (0..n)
                .map(|i| Change {
                    group: i,
                    limit: i % 5,
                    strategy: STRATEGIES[i % STRATEGIES.len()],
                    active: i % 2 == 1,
                })
                .collect();
            let args = object([("changes", value(changes)), ("dryRun", value(true))]);
            let conflict = object([("group", value(1)), ("reason", value("overlap"))]);
            let result = object([("accepted", value(n - 1)), ("conflicts", array([conflict]))]);
            let call = Call::new("validate_plan", args, result, 0);
            Cell::new(format!("{family}-{n}"), [call])
        })
        .into()
}
