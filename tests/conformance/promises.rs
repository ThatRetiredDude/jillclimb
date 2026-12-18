//! Promises/A+ cases identified by section and one-based registration order.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use jillclimb_harness::{Ordered, Result};

// Counts come from executing the pinned registration functions. The probe
// verifies its section's count before running the selected case.
const SECTIONS: [(&str, usize); 13] = [
    ("2.1.2", 6),
    ("2.1.3", 6),
    ("2.2.1", 20),
    ("2.2.2", 11),
    ("2.2.3", 11),
    ("2.2.4", 16),
    ("2.2.5", 4),
    ("2.2.6", 30),
    ("2.2.7", 104),
    ("2.3.1", 2),
    ("2.3.2", 10),
    ("2.3.3", 610),
    ("2.3.4", 42),
];

/// Each request runs one original upstream test in a fresh realm so prototype
/// changes and outstanding timers cannot affect neighboring cases.
#[test]
fn run() -> Result<()> {
    let license = env::var("LICENSE")?;
    let root = Path::new(&license).with_file_name("lib").join("tests");
    let mut suite = Ordered::sharded(4)?;
    let mut source = String::from(include_str!("promises.js"));
    for helper in ["testThreeCases", "reasons", "thenables"] {
        let module = fs::read_to_string(root.join("helpers").join(format!("{helper}.js")))?;
        writeln!(
            source,
            include_str!("promises_cases/export.js.in"),
            module = module,
            helper = helper
        )?;
    }

    let prefix = source.len();
    for (section, count) in SECTIONS {
        source.truncate(prefix);
        let module = fs::read_to_string(root.join(format!("{section}.js")))?;
        writeln!(
            source,
            include_str!("promises_cases/module.js.in"),
            module = module
        )?;
        let start = source.len();
        for number in 1..=count {
            source.truncate(start);
            writeln!(
                source,
                include_str!("promises_cases/start.js.in"),
                number = number,
                count = count
            )?;
            let id = format!("{section}/{number:03}");
            suite.submit("promises", &[source.as_bytes()], id, "ok promises")?;
        }
    }
    suite.finish()
}
