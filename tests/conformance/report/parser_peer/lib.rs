//! Compare TC39 parser cases without executing either input.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use jillclimb_engine::Engine;

const OBSERVE: &str = include_str!("observe.js");

/// A positive case compares two trees, not just two successful parses.
pub fn observe(id: &str, engine: Engine) -> Result<String> {
    let (group, name) = id.split_once('/').context("Missing parser case group")?;
    let stem = name
        .strip_suffix(".js")
        .context("Expected JavaScript input")?;
    let module = stem.strip_suffix(".module");
    let digest = module.unwrap_or(stem);
    ensure!(
        matches!(group, "early" | "fail" | "pass")
            && digest.len() == 16
            && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid parser case ID: {id}"
    );
    let manifest = PathBuf::from(env::var_os("PARSER_LICENSE").context("Missing parser data")?);
    let root = manifest.parent().context("Missing parser directory")?;
    let mut sources = vec![fs::read_to_string(root.join(id))?];
    if group == "pass" {
        sources.push(fs::read_to_string(root.join("pass-explicit").join(name))?);
    }
    // Pass fixtures as string literals, never as executable source.
    let inputs = serde_json::to_string(&sources)?;
    let shell = matches!(engine, Engine::SpiderMonkey);
    let goal = if module.is_some() { "module" } else { "script" };
    engine.run(&format!("{OBSERVE}\n({inputs}, {shell}, '{goal}');"))
}
