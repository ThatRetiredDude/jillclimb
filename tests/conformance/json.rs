//! RFC 8259 parsing tests from `JSONTestSuite`.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::Path;

use jillclimb_harness::{Result, Suite};

/// Preserve the original encoding, including malformed byte sequences. An
/// implementation-defined input still requires a genuine accept or reject.
#[test]
fn run() -> Result<()> {
    let root = Path::new(&env::var("LICENSE")?).with_file_name("test_parsing");
    let mut ids = Vec::new();
    for entry in fs::read_dir(&root)? {
        ids.push(
            entry?
                .file_name()
                .into_string()
                .map_err(|_| "invalid filename")?,
        );
    }
    ids.sort_unstable();
    let mut suite = Suite::start()?;
    for id in ids {
        let result = suite.request("json", &[&fs::read(root.join(&id))?])?;
        let passed = match id.split_once('_') {
            Some(("y", _)) => result == "ok",
            Some(("n", _)) => result == "throw SyntaxError",
            Some(("i", _)) => matches!(result.as_str(), "ok" | "throw SyntaxError"),
            _ => return Err(format!("unknown JSON test category {id}").into()),
        };
        suite.record(&id, passed, &result)?;
    }
    suite.finish()
}
