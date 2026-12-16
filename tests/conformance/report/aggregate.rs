//! Build the browser demo's report from the declared conformance shards.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use jillclimb_report::aggregate;

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let output = args.next().context("missing report destination")?;
    let stable = fs::read_to_string(args.next().context("missing stable status file")?)?;
    let volatile = fs::read_to_string(args.next().context("missing volatile status file")?)?;
    let report = aggregate(
        include_str!("catalog.json"),
        &stable,
        &volatile,
        &args.collect::<Vec<_>>(),
    )?;
    fs::write(output, serde_json::to_vec(&report)?)?;
    Ok(())
}
