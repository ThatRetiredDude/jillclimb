//! Version the browser's asset URLs together without changing the worker
//! pathname used as the key for saved timelines.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let site = PathBuf::from(args.next().ok_or("missing site directory")?);
    let mut files = BTreeMap::new();
    for path in args {
        let name = Path::new(&path).file_name().ok_or("missing filename")?;
        if files.insert(name.to_owned(), fs::read(&path)?).is_some() {
            return Err(format!("duplicate site filename: {path}").into());
        }
    }

    // Only published names and contents matter, not Bazel paths or input order.
    let mut hash = DefaultHasher::new();
    files.hash(&mut hash);
    let version = format!("?v={:016x}", hash.finish());
    fs::create_dir_all(&site)?;
    for (name, data) in files {
        let file = site.join(name);
        match file.extension().and_then(|ext| ext.to_str()) {
            Some("html" | "js") => {
                fs::write(file, str::from_utf8(&data)?.replace("?v=BUILD", &version))?;
            }
            _ => fs::write(file, data)?,
        }
    }
    Ok(())
}
