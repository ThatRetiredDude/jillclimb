//! Version the browser's asset URLs together without changing the worker
//! pathname used as the key for saved timelines.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

const COMMIT_HEX_LEN: usize = 40;
const DISPLAY_HEX_LEN: usize = 8;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let site = PathBuf::from(args.next().ok_or("missing site directory")?);
    let status = fs::read_to_string(args.next().ok_or("missing workspace status")?)?;
    let commit = build_commit(&status)?;
    let mut files = BTreeMap::new();
    for path in args {
        let name = Path::new(&path).file_name().ok_or("missing filename")?;
        if files.insert(name.to_owned(), fs::read(&path)?).is_some() {
            return Err(format!("duplicate site filename: {path}").into());
        }
    }

    // A new commit alone shouldn't invalidate cached copies of identical assets.
    let mut hash = DefaultHasher::new();
    files.hash(&mut hash);
    let version = format!("?v={:016x}", hash.finish());
    fs::create_dir_all(&site)?;
    for (name, data) in files {
        let file = site.join(name);
        match file.extension().and_then(|ext| ext.to_str()) {
            Some(ext @ ("html" | "js")) => {
                let mut text = str::from_utf8(&data)?.replace("?v=BUILD", &version);
                if ext == "html" {
                    text = text.replace("BUILD_COMMIT", commit);
                }
                fs::write(file, text)?;
            }
            _ => fs::write(file, data)?,
        }
    }
    Ok(())
}

// Publish only a validated commit prefix, never other workspace metadata.
fn build_commit(status: &str) -> Result<&str, &'static str> {
    let mut commits = status
        .lines()
        .filter_map(|line| line.strip_prefix("STABLE_JILLCLIMB_COMMIT "));
    let Some(sha) = commits.next() else {
        return Ok("unknown");
    };
    if commits.next().is_some()
        || sha.len() != COMMIT_HEX_LEN
        || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("invalid jillclimb build commit");
    }
    Ok(&sha[..DISPLAY_HEX_LEN])
}
