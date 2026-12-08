//! TC39 parser tests are parse-only, including the paired precedence tests.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::Path;

use jillclimb_harness::{Result, Suite};

fn names(dir: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        if name.ends_with(".js") {
            names.insert(name);
        }
    }
    Ok(names)
}

fn parse(suite: &mut Suite, root: &Path, id: &str) -> Result<String> {
    let mode = if id.ends_with(".module.js") {
        "parse-module"
    } else {
        "parse-script"
    };
    suite.request(mode, &[&fs::read(root.join(id))?])
}

/// Both versions must produce the same normalized tree. Accepting both parses
/// without a fingerprint would miss bugs in precedence and associativity.
#[test]
fn run() -> Result<()> {
    let license = env::var("LICENSE")?;
    let root = Path::new(&license).parent().ok_or("missing suite root")?;
    let pairs = names(&root.join("pass"))?;
    if pairs != names(&root.join("pass-explicit"))? {
        return Err("unpaired parser tests".into());
    }
    let mut suite = Suite::start()?;
    for name in pairs {
        let id = format!("pass/{name}");
        let first = parse(&mut suite, root, &id)?;
        let second = parse(&mut suite, root, &format!("pass-explicit/{name}"))?;
        // The protocol requires a nonempty value after "ok ".
        let equal = first == second && first.starts_with("ok ");
        suite.record(&id, equal, &format!("{first} | {second}"))?;
    }
    for group in ["early", "fail"] {
        for name in names(&root.join(group))? {
            let id = format!("{group}/{name}");
            let result = parse(&mut suite, root, &id)?;
            suite.record(&id, result == "parse SyntaxError", &result)?;
        }
    }
    suite.finish()
}
