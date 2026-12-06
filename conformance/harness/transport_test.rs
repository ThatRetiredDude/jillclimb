#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::Path;

use harness::{Ordered, Result, Suite};

/// Force the second reply to arrive first and reuse every worker. A
/// transport failure must still reject the run and preserve its ordered prefix.
#[test]
fn report_order_and_incomplete_runs() -> Result<()> {
    let report = Path::new(&env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("results.tsv");
    let parts: &[&[u8]] = &[b"\0\xff\n", b""];
    let mut serial = Suite::start()?;
    for index in 1..=9 {
        let reply = serial.request("ordered", parts)?;
        serial.record(&index.to_string(), reply == format!("ok {index}"), &reply)?;
    }
    serial.finish()?;
    let reference = fs::read(&report)?;

    let mut ordered = Ordered::start()?;
    for index in 1..=9 {
        ordered.submit("ordered", parts, index.to_string(), &format!("ok {index}"))?;
    }
    ordered.finish()?;
    assert_eq!(fs::read(&report)?, reference);

    for (mode, error, count) in [
        ("silent", "invalid or missing response", 1),
        ("malformed", "invalid or missing response", 1),
        ("extra", "unexpected trailing response", 2),
        ("nonzero", "incomplete suite", 2),
        ("ordinary", "case inventory differs", 2),
    ] {
        let mut suite = Ordered::start()?;
        suite.submit("ordinary", parts, "1".to_owned(), "ok 1")?;
        suite.submit(mode, parts, "2".to_owned(), "ok 2")?;
        let message = suite.finish().unwrap_err().to_string();
        assert!(message.contains(error), "{mode}: {message}");
        let prefix = fs::read_to_string(&report)?;
        assert_eq!(prefix.lines().count(), count + 1);
        assert!(reference.starts_with(prefix.as_bytes()));
    }
    Ok(())
}
