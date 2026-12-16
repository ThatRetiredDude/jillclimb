//! Render the browser's configured dependencies and their original license texts.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fs;
use std::io::Write;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1).peekable();
    let mut out = fs::File::create(args.next().ok_or("missing output")?)?;
    let project = fs::read_to_string(args.next().ok_or("missing project NOTICE")?)?;
    // The source inventory also lists test suites. Runtime data has its
    // own entries below, but the specification notices live only in NOTICE.
    let (header, sources) = project
        .split_once("Vendored code and data\n")
        .ok_or("missing source inventory in NOTICE")?;
    let (_, ecma) = sources
        .split_once("ECMAScript specifications\n")
        .and_then(|(_, section)| section.split_once("\n\n"))
        .ok_or("missing specification notices in NOTICE")?;
    let (copyright, _) = header
        .split_once("\n\n")
        .ok_or("missing copyright in NOTICE")?;
    let project = copyright.lines().next().ok_or("missing project name")?;
    let project_prefix = format!("{project} — ");
    let mut notices = BTreeMap::<String, BTreeSet<_>>::new();
    // Sort the project first in both the index and the full texts.
    let mut add = |text: String, title: String| {
        let dependency = !title.starts_with(&project_prefix);
        notices.entry(text).or_default().insert((dependency, title));
    };

    // The specifications include custom document terms as well as software licenses.
    add(
        ecma.to_owned(),
        title(
            "ECMAScript specifications",
            "LicenseRef-ECMAScript-Specifications",
        )?,
    );
    while let Some(kind) = args.next() {
        let value = args.next().ok_or("missing title or Cargo metadata")?;
        let (title, files) = match kind.as_str() {
            "--notice" => {
                let spdx = args.next().ok_or("missing SPDX expression")?;
                let path = args.next().ok_or("missing license file")?;
                (title(&value, &spdx)?, vec![path])
            }
            "--crate" => {
                let files = std::iter::from_fn(|| args.next_if(|s| !s.starts_with("--")))
                    .collect::<Vec<_>>();
                (crate_title(&fs::read_to_string(value)?, &files)?, files)
            }
            _ => return Err(format!("unknown input {kind}").into()),
        };
        for path in files {
            let text = fs::read_to_string(&path)?;
            if text.trim().is_empty() {
                return Err(format!("empty license: {path}").into());
            }
            add(text, title.clone());
        }
    }

    writeln!(
        out,
        "{copyright}\n\nBrowser demo — open source licenses and notices"
    )?;
    writeln!(out, "\nWhen crates offer a choice, we use MIT.\n")?;
    for (_, title) in notices.values().flatten().collect::<BTreeSet<_>>() {
        writeln!(out, "  {title}")?;
    }

    // Group only byte-identical texts so distinct copyrights always survive.
    let mut groups: Vec<_> = notices.into_iter().collect();
    groups.sort_by(|a, b| a.1.cmp(&b.1));
    let divider = "=".repeat(60);
    for (text, titles) in groups {
        writeln!(out, "\n{divider}\n")?;
        for (_, title) in titles {
            writeln!(out, "{title}")?;
        }
        writeln!(out, "\n{}", text.trim_end())?;
    }
    Ok(())
}

fn title(name: &str, license: &str) -> Result<String, Box<dyn Error>> {
    if name.trim().is_empty() || name.contains(['\r', '\n']) {
        return Err("expected a nonempty, single-line package name".into());
    }
    spdx::Expression::parse(license)
        .map_err(|error| format!("invalid SPDX expression for {name}: {error}"))?;
    Ok(format!("{name} — {license}"))
}

fn crate_title(metadata: &str, files: &[String]) -> Result<String, Box<dyn Error>> {
    let field = |key| {
        metadata
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("missing {key} in Cargo metadata"))
    };
    let name = field("CARGO_PKG_NAME=")?;
    let version = field("CARGO_PKG_VERSION=")?;
    let license = field("CARGO_PKG_LICENSE=")?.replace('/', " OR ");
    let has = |file: &str| files.iter().any(|p| Path::new(p).ends_with(file));

    // Fail closed on new expressions, particularly additional AND obligations.
    match license.as_str() {
        "MIT"
        | "MIT OR Apache-2.0"
        | "Apache-2.0 OR MIT"
        | "Unlicense OR MIT"
        | "0BSD OR MIT OR Apache-2.0"
        | "MIT OR Zlib OR Apache-2.0" => {}
        "(MIT OR Apache-2.0) AND Unicode-3.0" if has("LICENSE-UNICODE") => {}
        _ => return Err(format!("review license for {name} {version}: {license}").into()),
    }
    if !has("LICENSE-MIT") && !has("LICENSE-MIT.md") {
        return Err(format!("missing MIT text for {name} {version}").into());
    }
    // The matching wasm-bindgen-cli-support release supplies the generated
    // JavaScript templates under the same license as the Rust crate.
    let mut package = format!("{name} {version}");
    if name == "wasm-bindgen" {
        package.push_str(" (including wasm-bindgen-cli-support templates)");
    }
    title(&package, &license)
}
