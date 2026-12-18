//! Run the `SunSpider` 1.0 scripts with their original self-checks.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

const ROOT: &str = "PerformanceTests/SunSpider/tests/sunspider-1.0";

/// Every script in the upstream list must finish and produce its expected result.
#[test]
fn sunspider() {
    let mut suite = Suite::new("sunspider", 26);
    for name in suite.read(&format!("{ROOT}/LIST")).lines() {
        // Three upstream files lack self-checks. Check their final UTC
        // dates or total lengths after all email and ZIP code validations.
        let check = match name {
            "date-format-tofte" => {
                include_str!("cases/short_time.js")
            }
            "date-format-xparb" => {
                include_str!("cases/short_date.js")
            }
            "string-validate-input" => include_str!("cases/end_result.js"),
            _ => include_str!("cases/complete.js"),
        };
        let file = format!("{ROOT}/{name}.js");
        suite.run(name, &[&file], "", check);
    }
    suite.finish();
}
