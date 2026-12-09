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
                "shortFormat === '2008-05-01' && longFormat === 'Thursday, May 01, 2008 5:31:22 PM'"
            }
            "date-format-xparb" => {
                "shortFormat === '2017-09-05' && longFormat === 'Tuesday, September 05, 2017 7:43:48 AM'"
            }
            "string-validate-input" => "endResult.length === 462000",
            _ => "true",
        };
        let file = format!("{ROOT}/{name}.js");
        suite.run(name, &[&file], "", check);
    }
    suite.finish();
}
