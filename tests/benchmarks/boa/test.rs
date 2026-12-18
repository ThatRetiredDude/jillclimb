//! Run the V8 v7 workload set used by Boa's interpreter comparisons.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

const ROOT: &str = "benchmarks/v8-v7";
// V7 discards the frame. Check the diagonal of the density field against
// an independent scalar solution of one 128x128 step, truncating each
// sample to thousandths. In v7 the horizontal boundary loop for b=1
// is a no-op (it tests i after the previous loop, instead of j).
const NAVIER: &str = include_str!("cases/solver.js");
// V7 discards the match results. Observe just the first two batches of
// runBlock0, then restore exec. The counts come from an independent replay
// of the seeded input mutations and ASCII URL pattern.
const REGEXP: &str = include_str!("cases/prototype.js");

/// Each registered workload must finish setup, one fixed run and teardown.
#[test]
fn boa() {
    let mut suite = Suite::new("boa-v8-v7", 8);
    let inventory = suite.read(&format!("{ROOT}/run.js"));
    for line in inventory.lines() {
        let Some(path) = line.strip_prefix("load('") else {
            continue;
        };
        let name = path.strip_suffix(".js');").unwrap();
        if name == "base" {
            continue;
        }
        let count = if matches!(name, "crypto" | "earley-boyer") {
            2
        } else {
            1
        };
        let setup = match name {
            "navier-stokes" => NAVIER,
            "regexp" => REGEXP,
            _ => "",
        };
        let check = format!(
            include_str!("cases/shell.js.in"),
            setup = setup,
            count = count
        );
        let file = format!("{ROOT}/{name}.js");
        suite.run(name, &["benchmarks/v8-v7/base.js", &file], "", &check);
    }
    suite.finish();
}
