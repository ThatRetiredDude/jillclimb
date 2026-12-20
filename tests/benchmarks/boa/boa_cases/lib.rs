//! Run the V8 v7 workload set used by Boa's interpreter comparisons.
//!
//! The Navier–Stokes probe floors each diagonal density times 1000. The
//! reference sum comes from a scalar 128×128 step. It reproduces v7's
//! b=1 boundary loop, which tests the previous loop's i instead of j.
//! The regexp probe checks URL matches, scheme count and total host length
//! against a seeded replay of the first two `runBlock0` batches.
#![forbid(unsafe_code)]

use jillclimb_benchmark_inputs::{Case, Fixtures, Script, ScriptSuite};

const ROOT: &str = "benchmarks/v8-v7";
pub const SUITE: ScriptSuite = ScriptSuite {
    name: "boa-v8-v7",
    count: 8,
    defaults: "richards",
    directories: include!("index.rs"),
    inventory,
    load,
};

fn inventory(fixtures: &Fixtures) -> Vec<String> {
    fixtures
        .read(&format!("{ROOT}/run.js"))
        .lines()
        .filter_map(|line| line.strip_prefix("load('"))
        .map(|path| path.strip_suffix(".js');").expect("invalid v7 script path"))
        .filter(|&name| name != "base")
        .map(str::to_owned)
        .collect()
}

fn load(fixtures: &Fixtures, case: &Case) -> Script {
    let count = case.get("count.txt").map_or(1, |s| {
        s.trim().parse::<usize>().expect("invalid workload count")
    });
    let setup = match case.name {
        "navier-stokes" | "regexp" => case.require("setup.js"),
        _ => "",
    };
    let check = format!(include_str!("driver.js.in"), setup = setup, count = count);
    let file = format!("{ROOT}/{}.js", case.name);
    fixtures.script(&["benchmarks/v8-v7/base.js", &file], "", &check)
}
