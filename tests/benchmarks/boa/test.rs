//! Run the V8 v7 workload set used by Boa's interpreter comparisons.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

const ROOT: &str = "benchmarks/v8-v7";
// V7 discards the frame. Check the diagonal of the density field against
// an independent scalar solution of one 128x128 step, truncating each
// sample to thousandths. In v7 the horizontal boundary loop for b=1
// is a no-op (it tests i after the previous loop, instead of j).
const NAVIER: &str = "
    ok = false;
    solver.setDisplayFunction(function(field) {
        var sum = 0;
        for (var j = 0; j < 128; j++) sum += Math.floor(1000 * field.getDensity(j, j));
        ok = sum === 23233;
    });
";
// V7 discards the match results. Observe just the first two batches of
// runBlock0, then restore exec. The counts come from an independent replay
// of the seeded input mutations and ASCII URL pattern.
const REGEXP: &str = "
    ok = false;
    var proto = Object.getPrototypeOf(/./);
    var exec = proto.exec;
    var calls = 0, schemes = 0, hostUnits = 0;
    proto.exec = function(input) {
        var m = exec.call(this, input);
        if (++calls <= 6511) {
            if (m !== null) throw new Error('unexpected prefix match');
        } else {
            if (m === null || m.index !== 0 || m[0] !== input || m.length !== 12)
                throw new Error('invalid URL match');
            if (m[3] !== undefined) {
                schemes++;
                hostUnits += m[4].length;
            }
            if (calls === 6511 + 1844) {
                proto.exec = exec;
                ok = schemes === 1583 && hostUnits === 25753;
            }
        }
        return m;
    };
";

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
            "
            var ok = true;
            var tests = BenchmarkSuite.suites[0].benchmarks;
            for (var i = 0; i < tests.length; i++) {{
                tests[i].Setup();
                {setup}
                tests[i].run();
                tests[i].TearDown();
            }}
            ok && BenchmarkSuite.suites.length === 1 && i === {count};
        "
        );
        let file = format!("{ROOT}/{name}.js");
        suite.run(name, &["benchmarks/v8-v7/base.js", &file], "", &check);
    }
    suite.finish();
}
