#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::Path;

use jillclimb_harness::{Result, Suite};

/// Compare a successful greeting with both true and deliberately false
/// expectations. A newly passing case must never cancel out a regression.
#[test]
fn check_verdicts() -> Result<()> {
    let mut suite = Suite::start()?;
    for (id, expected) in [
        ("good", "hello world"),
        ("bad", "throw Error"),
        ("fixed", "hello world"),
        ("regressed", "throw Error"),
        ("excepted", "throw Error"),
        ("conflict", "throw Error"),
        ("resolved", "hello world"),
        ("drift", "throw Error"),
    ] {
        let reply = suite.request("greeting", &[])?;
        suite.record(id, reply == expected, &reply)?;
    }
    let Err(error) = suite.finish() else {
        return Err("accepted mismatched expectations".into());
    };
    assert_eq!(error.to_string(), "results differ from suite expectations");

    let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
    let report = fs::read_to_string(Path::new(&dir).join("results.tsv"))?;
    assert_eq!(
        report,
        "case\tverdict\tobservation\n\
        good\tPASS\thello world\n\
        bad\tXFAIL\thello world\n\
        fixed\tXPASS\thello world\n\
        regressed\tFAIL\thello world\n\
        excepted\tEXCEPTION\thello world\n\
        conflict\tCONFLICT\thello world\n\
        resolved\tXPASS\thello world\n\
        drift\tFAIL\thello world\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&dir).join("exceptions.tsv"))?,
        "case\tverdict\tobservation\treason\n\
        conflict\tCONFLICT\thello world\tOpposing expectations\n\
        excepted\tEXCEPTION\thello world\tDeliberate fixture error\n"
    );
    Ok(())
}
