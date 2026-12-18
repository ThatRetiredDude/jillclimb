//! Replay supplemental scripts using their own assertion helpers or output baselines.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde_json::json;

const OBSERVE: &str = include_str!("observe.raw.js");

/// Only load paths listed by the repository rule, never arbitrary result IDs.
pub fn script(profile: &str, id: &str) -> Result<Option<String>> {
    let (key, path) = match profile {
        "jerry" if id.starts_with("tests/jerry/regexp-") => ("JERRY", id.to_owned()),
        "mjsunit" if id.starts_with("es6/") => ("MJSUNIT", format!("test/mjsunit/{id}.js")),
        // Skip shift_unshift.js because it needs a second realm via WScript.LoadScript.
        "chakra" if id.starts_with("test/Array/") && id != "test/Array/shift_unshift.js" => {
            ("CHAKRA", id.to_owned())
        }
        _ => return Ok(None),
    };
    let manifest = PathBuf::from(env::var(key)?);
    let inventory = fs::read_to_string(&manifest)?;
    let read = |file: &str| -> Result<String> {
        ensure!(
            inventory
                .lines()
                .any(|row| row.split_once('\t').is_some_and(|(name, _)| name == file)),
            "not a pinned {profile} fixture: {file}"
        );
        Ok(fs::read_to_string(manifest.with_file_name(file))?)
    };
    let Some(stem) = path.strip_suffix(".js") else {
        return Ok(None);
    };
    let source = read(&path)?;
    let helper = match key {
        "MJSUNIT" => read("test/mjsunit/mjsunit.js")?,
        "CHAKRA" if id == "test/Array/array_splice_515632.js" => {
            read("test/UnitTestFramework/UnitTestFramework.js")?
        }
        _ => String::new(),
    };
    let baseline = if key == "CHAKRA" {
        // These two rlexe.xml entries name a different baseline stem.
        let name = match stem {
            "test/Array/push1" => "test/Array/push1_2",
            "test/Array/array_splice3" => "test/Array/array_splice3_3",
            _ => stem,
        };
        Some(read(&format!("{name}.baseline"))?)
    } else {
        None
    };
    let input =
        json!({ "profile": profile, "source": source, "helper": helper, "baseline": baseline });
    Ok(Some(format!(
        include_str!("lib_cases/observe.js.in"),
        OBSERVE = OBSERVE,
        input = input
    )))
}
