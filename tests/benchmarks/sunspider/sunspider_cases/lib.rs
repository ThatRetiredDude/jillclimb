//! Run the `SunSpider` 1.0 scripts in the order of their upstream list.
//! The three scripts without assertions have local checks on their final
//! UTC dates or the result length after email and ZIP code validation.
#![forbid(unsafe_code)]

use jillclimb_benchmark_inputs::{Case, Fixtures, Script, ScriptSuite};

const ROOT: &str = "PerformanceTests/SunSpider/tests/sunspider-1.0";
pub const SUITE: ScriptSuite = ScriptSuite {
    name: "sunspider",
    count: 26,
    defaults: "math-spectral-norm",
    directories: include!("index.rs"),
    inventory,
    load,
};

fn inventory(fixtures: &Fixtures) -> Vec<String> {
    fixtures
        .read(&format!("{ROOT}/LIST"))
        .lines()
        .map(str::to_owned)
        .collect()
}

fn load(fixtures: &Fixtures, case: &Case) -> Script {
    let check = match case.name {
        "date-format-tofte" | "date-format-xparb" | "string-validate-input" => {
            case.require("check.js")
        }
        _ => include_str!("complete.js"),
    };
    let file = format!("{ROOT}/{}.js", case.name);
    fixtures.script(&[&file], "", check)
}
