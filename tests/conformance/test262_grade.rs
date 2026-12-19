//! Join the pinned inventory with the independently scheduled observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;

use jillclimb_harness::{Ordered, Result};

/// The same inventory, prerequisite ledgers and outcomes feed both reports.
#[test]
fn run() -> Result<()> {
    let plan = PathBuf::from(env::var_os("CASE_PLAN").ok_or("missing case plan")?);
    let output = PathBuf::from(
        env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").ok_or("missing output directory")?,
    );
    for ledger in ["support.tsv", "languages.tsv"] {
        fs::copy(plan.join(ledger), output.join(ledger))?;
    }
    Ordered::grade(
        BufReader::new(File::open(plan.join("cases.tsv"))?),
        BufReader::new(File::open(env::var("CASE_RESULTS")?)?),
    )
}
