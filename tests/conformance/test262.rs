//! Execution rules from the pinned Test262 revision of `INTERPRETING.md`.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::env;
use std::fs;
use std::iter::Peekable;
use std::path::Path;

use jillclimb_harness::{Dispute, Ordered, Requirement, Result};
use jillclimb_support::{Support, frontmatter_lines, skipped_checks};

// ECMA-262 §15.7 FieldDefinition passes Await into the initializer.
// These expectations instead give it ordinary function grammar.
const DISPUTES: &[Dispute] = &[Dispute {
    reference: "https://github.com/tc39/ecma262/issues/3333",
    cases: &[
        "staging/sm/fields/await-identifier-module-3.js:module",
        "staging/sm/fields/await-identifier-script.js:sloppy",
        "staging/sm/fields/await-identifier-script.js:strict",
    ],
}];

type Files = BTreeMap<String, Vec<u8>>;

/// Only fixture bytes are granted. Include every sibling name so a loader
/// can distinguish an absent file from one the guest may not read.
struct Directory {
    names: String,
    fixtures: Files,
}

impl Directory {
    fn read(path: &Path) -> Result<Self> {
        let mut names = Vec::new();
        for entry in fs::read_dir(path)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| "invalid filename")?;
            names.push(name);
        }
        names.sort_unstable();
        Ok(Self {
            names: names.join("\0"),
            fixtures: Files::new(),
        })
    }
}

struct Metadata<'a> {
    frontmatter: &'a str,
    body: &'a str,
    esid: &'a str,
    features: Vec<&'a str>,
    locales: Vec<&'a str>,
    flags: Vec<&'a str>,
    includes: Vec<&'a str>,
    expected: String,
}

impl<'a> Metadata<'a> {
    /// Read the execution fields of the pinned revision's frontmatter. No
    /// tests are excluded based on their features, locales or directory.
    fn parse(source: &'a str) -> Result<Self> {
        let (_, rest) = source.split_once("/*---").ok_or("missing frontmatter")?;
        let (frontmatter, body) = rest.split_once("---*/").ok_or("unterminated frontmatter")?;
        let mut meta = Self {
            frontmatter,
            body,
            esid: "",
            features: Vec::new(),
            locales: Vec::new(),
            flags: Vec::new(),
            includes: Vec::new(),
            expected: "ok".into(),
        };
        let mut lines = frontmatter_lines(frontmatter).peekable();
        while let Some(line) = lines.next() {
            if let Some(value) = line.strip_prefix("flags:") {
                meta.flags = list(value, &mut lines)?;
                for &flag in &meta.flags {
                    match flag {
                        "async" | "onlyStrict" | "noStrict" | "raw" | "module" | "generated"
                        | "CanBlockIsTrue" | "CanBlockIsFalse" => {}
                        _ => return Err(format!("unknown flag {flag}").into()),
                    }
                }
            } else if let Some(value) = line.strip_prefix("esid:") {
                meta.esid = value.trim();
            } else if let Some(value) = line.strip_prefix("features:") {
                meta.features = list(value, &mut lines)?;
            } else if let Some(value) = line.strip_prefix("locale:") {
                meta.locales = list(value, &mut lines)?;
            } else if let Some(value) = line.strip_prefix("includes:") {
                meta.includes = list(value, &mut lines)?;
            } else if line.starts_with("negative:") {
                let phase = match lines.next().ok_or("missing phase")?.trim() {
                    "phase: parse" => "parse",
                    "phase: resolution" => "resolution",
                    "phase: runtime" => "throw",
                    other => return Err(format!("invalid phase {other}").into()),
                };
                let error = lines.next().ok_or("missing type")?.trim();
                let class = error.strip_prefix("type: ").ok_or("invalid type")?;
                meta.expected = format!("{phase} {class}");
            }
        }
        Ok(meta)
    }

    fn requirement(&self) -> Requirement {
        // Unfinished proposals in the pinned Test262 features.txt. See the
        // TC39 registry revision and promotion policy in the README.
        for &feature in &self.features {
            if matches!(
                feature,
                "ShadowRealm"
                    | "await-dictionary"
                    | "decorators"
                    | "error-stack-accessor"
                    | "export-defer"
                    | "immutable-arraybuffer"
                    | "import-bytes"
                    | "import-defer"
                    | "legacy-regexp"
                    | "nonextensible-applies-to-private"
                    | "source-phase-imports"
                    | "source-phase-imports-module-source"
            ) {
                return Requirement::Proposal;
            }
        }
        Requirement::Required
    }

    fn variants(&self) -> &'static [&'static str] {
        // Raw modules still use the Module grammar, without a prelude.
        if self.flags.contains(&"module") {
            &["module"]
        } else if self.flags.contains(&"raw") {
            &["raw"]
        } else if self.flags.contains(&"onlyStrict") {
            &["strict"]
        } else if self.flags.contains(&"noStrict") {
            &["sloppy"]
        } else {
            &["sloppy", "strict"]
        }
    }
}

fn list<'a>(
    value: &'a str,
    lines: &mut Peekable<impl Iterator<Item = &'a str>>,
) -> Result<Vec<&'a str>> {
    let value = value.trim();
    if value.is_empty() {
        let mut entries = Vec::new();
        while let Some(&line) = lines.peek() {
            let Some(entry) = line.trim().strip_prefix("- ") else {
                break;
            };
            lines.next();
            entries.push(entry);
        }
        if entries.is_empty() {
            return Err("missing list entries".into());
        }
        return Ok(entries);
    }
    let entries = value.strip_prefix('[').ok_or("missing opening bracket")?;
    let entries = entries.strip_suffix(']').ok_or("missing closing bracket")?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    Ok(entries.split(',').map(str::trim).collect())
}

fn files(root: &Path) -> Result<Vec<String>> {
    let mut pending = vec![root.to_path_buf()];
    let mut paths = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("invalid filename")?;
                paths.push(name.to_owned());
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

/// Harness entries run as separate global scripts in order. Module fixtures
/// resolve relative to the program. Async success requires the completion signal.
fn execute(
    suite: &mut Ordered,
    support: &Support,
    path: &str,
    source: &str,
    harness: &Files,
    directory: Option<&Directory>,
) -> Result<()> {
    let meta = Metadata::parse(source)?;
    let mut missing =
        support.missing_in(meta.esid, &meta.features, &meta.locales, meta.frontmatter)?;
    if missing.is_none() && meta.expected == "ok" {
        missing = skipped_checks(meta.body, &meta.flags)?;
    }
    let asynchronous = meta.flags.contains(&"async");
    let mode = match (meta.flags.contains(&"module"), asynchronous) {
        (true, true) => "async-module",
        (true, false) => "module",
        (false, true) => "async-script",
        (false, false) => "script",
    };
    let can_block = if meta.flags.contains(&"CanBlockIsTrue") {
        "true"
    } else if meta.flags.contains(&"CanBlockIsFalse") {
        "false"
    } else {
        "default"
    };
    let name = path.rsplit('/').next().ok_or("missing test basename")?;
    let mut context = vec![name.as_bytes(), can_block.as_bytes()];
    if !meta.flags.contains(&"raw") {
        let mut prelude = vec!["assert.js", "sta.js"];
        if asynchronous {
            prelude.push("doneprintHandle.js");
        }
        prelude.extend(&meta.includes);
        for helper in prelude {
            let key = format!("harness/{helper}");
            let (file, bytes) = harness.get_key_value(&key).ok_or(key)?;
            context.extend([file.as_bytes(), bytes.as_slice()]);
        }
    }
    if let Some(directory) = directory {
        for (file, bytes) in &directory.fixtures {
            context.extend([file.as_bytes(), bytes.as_slice()]);
        }
        context.extend([b"module-directory".as_slice(), directory.names.as_bytes()]);
    }
    for &variant in meta.variants() {
        let strict;
        let code = if variant == "strict" {
            strict = format!("\"use strict\";\n{source}");
            &strict
        } else {
            source
        };
        let mut parts = vec![code.as_bytes()];
        parts.extend_from_slice(&context);
        suite.submit_checked(
            mode,
            &parts,
            format!("{path}:{variant}"),
            &meta.expected,
            missing.as_deref(),
            meta.requirement(),
        )?;
    }
    Ok(())
}

/// Each required execution is an independent case. A negative must fail in
/// the named phase with the named exception, never with a harness or VM error.
#[test]
fn run() -> Result<()> {
    let license = env::var("LICENSE")?;
    let root = Path::new(&license).parent().ok_or("missing suite root")?;
    let mut harness = Files::new();
    for name in files(&root.join("harness"))? {
        let key = format!("harness/{name}");
        let bytes = fs::read(root.join(&key))?;
        harness.insert(key, bytes);
    }

    let test = root.join("test");
    let mut directories = BTreeMap::new();
    let mut programs = Vec::new();
    for path in files(&test)? {
        if path.contains("_FIXTURE") {
            let (dir, name) = path.rsplit_once('/').ok_or("missing fixture directory")?;
            let bytes = fs::read(test.join(&path))?;
            let directory = match directories.entry(dir.to_owned()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(Directory::read(&test.join(dir))?),
            };
            directory.fixtures.insert(format!("./{name}"), bytes);
        } else {
            // One upstream test has frontmatter but no .js extension.
            programs.push(path);
        }
    }

    // A missing fixture could make a resolution-negative test falsely pass.
    if directories
        .values()
        .map(|d| d.fixtures.len())
        .sum::<usize>()
        != 313
    {
        return Err("fixture inventory differs from pinned Test262".into());
    }
    let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
    let support = Support::probe(
        fs::File::create(Path::new(&dir).join("support.tsv"))?,
        fs::File::create(Path::new(&dir).join("languages.tsv"))?,
    )?;
    let mut suite = Ordered::sharded_with_disputes(16, DISPUTES)?;
    for path in programs {
        let (dir, _) = path.rsplit_once('/').ok_or("missing test directory")?;
        let source = fs::read_to_string(test.join(&path))?;
        execute(
            &mut suite,
            &support,
            &path,
            &source,
            &harness,
            directories.get(dir),
        )
        .map_err(|error| format!("{path}: {error}"))?;
    }
    suite.finish()
}
