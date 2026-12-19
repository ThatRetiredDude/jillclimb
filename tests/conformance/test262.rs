//! Execution rules from the pinned Test262 revision of `INTERPRETING.md`.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::iter::Peekable;
use std::path::Path;

use jillclimb_harness::{Requirement, Result};
use jillclimb_support::{Support, frontmatter_lines, skipped_checks_with};

// The circular export fixture references this standalone test as a sibling.
// INTERPRETING.md requires its original bytes, even when it isn't the root.
const CIRCULAR: &str = "language/module-code/instn-iee-err-circular.js";

type Files = BTreeMap<String, Vec<u8>>;

// Store inputs in pages so that common helpers and module fixtures have one
// copy per page, not per variant. Each action reads just its own request.
// The result of a prerequisite probe belongs to the grader, never the worker.
struct Plan {
    grades: BufWriter<File>,
    count: usize,
    page: usize,
    offsets: Vec<u64>,
    data: Vec<u8>,
    parts: BTreeMap<Vec<u8>, usize>,
    files: std::iter::Skip<env::ArgsOs>,
}

impl Plan {
    fn add(
        &mut self,
        mode: &str,
        parts: &[&[u8]],
        id: String,
        expected: &str,
        missing: Option<&str>,
        requirement: Requirement,
    ) -> Result<()> {
        let kind = match requirement {
            Requirement::Required => "required",
            Requirement::Proposal => "proposal",
        };
        let missing = missing.unwrap_or_default();
        if [id.as_str(), mode, expected, missing]
            .iter()
            .any(|s| s.chars().any(char::is_control))
        {
            return Err("invalid case metadata".into());
        }
        writeln!(
            self.grades,
            "{}\t{id}\t{mode}\t{expected}\t{missing}\t{kind}",
            self.count
        )?;
        let mut row = format!("{} {mode}", self.count);
        for &part in parts {
            let start = if let Some(&start) = self.parts.get(part) {
                start
            } else {
                let start = self.data.len();
                self.data.extend_from_slice(part);
                self.parts.insert(part.to_vec(), start);
                start
            };
            use std::fmt::Write;
            write!(row, " {start}:{}", part.len())?;
        }
        self.offsets.push(self.data.len().try_into()?);
        writeln!(self.data, "{row}")?;
        self.count += 1;
        if self.offsets.len() == self.page {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.offsets.is_empty() {
            return Ok(());
        }
        // The nth offset is n+1 words back from EOF, even on a short last page.
        for offset in self.offsets.drain(..).rev() {
            self.data.extend_from_slice(&offset.to_le_bytes());
        }
        fs::write(self.files.next().ok_or("missing request page")?, &self.data)?;
        self.parts.clear();
        self.data.clear();
        Ok(())
    }
}

/// Some imported tests still depend on their original shell. Keep these
/// grants out of ordinary realms and keep the subject bytes unchanged.
#[derive(Default)]
struct Shell {
    grant: &'static str,
    setup: &'static str,
    check: &'static str,
    counted: Option<&'static str>,
}

impl Shell {
    fn for_script(path: &str) -> Self {
        let mut shell = Self::default();
        match path {
            "staging/sm/expressions/constant-folded-labeled-statement.js"
            | "staging/sm/regress/regress-373843.js" => {
                shell.grant = "disassemble";
                shell.setup = include_str!("test262_cases/disassemble.js");
                shell.counted = Some("disassembly");
                shell.check = include_str!("test262_cases/one_assertion.js");
            }
            "built-ins/Object/defineProperty/S15.2.3.6_A1.js" => {
                shell.setup = include_str!("shell/form.js");
                shell.check = include_str!("test262_cases/instance.js");
            }
            "staging/sm/async-functions/inner-caller.js"
            | "staging/explicit-resource-management/async-disposable-stack-disposed-getter.js" => {
                shell.counted = Some("discarded-async-assertions");
                shell.check = include_str!("test262_cases/two_assertions.js");
            }
            "staging/sm/TypedArray/slice-memcpy.js" => {
                shell.grant = "share";
                shell.setup = include_str!("shell/shared.js");
                shell.check = include_str!("test262_cases/cross_realm.js");
            }
            "staging/sm/regress/regress-642247.js" => {
                shell.grant = "timeout";
                shell.setup = include_str!("test262_cases/timeout.js");
                shell.check = include_str!("test262_cases/timeout_check.js");
            }
            _ => {}
        }
        shell
    }

    fn install(&self, context: &mut Vec<&[u8]>) {
        if !self.grant.is_empty() {
            context.extend([b"shell".as_slice(), self.grant.as_bytes()]);
        }
        if !self.setup.is_empty() {
            context.extend([b"harness/shell.js".as_slice(), self.setup.as_bytes()]);
        }
        if self.counted.is_some() {
            context.extend([
                b"harness/assertions.js".as_slice(),
                include_bytes!("shell/assertions.js"),
            ]);
        }
        if !self.check.is_empty() {
            context.extend([b"postlude".as_slice(), self.check.as_bytes()]);
        }
    }
}

/// Keep the original subject intact. The replay may retain one expression
/// or await it inside an existing catch, without replacing its assertions.
struct Probe {
    needle: String,
    capture: String,
    check: String,
}

impl Probe {
    fn inventory() -> Result<BTreeMap<&'static str, Self>> {
        let mut probes = BTreeMap::new();
        for row in include_str!("vendor/test262/rejection_probes.tsv").lines() {
            let mut columns = row.split('\t');
            let (Some(id), Some(operation), Some(needle), Some(check), None) = (
                columns.next(),
                columns.next(),
                columns.next(),
                columns.next(),
                columns.next(),
            ) else {
                return Err("invalid detached rejection probe".into());
            };
            let needle = needle.replace("\\n", "\n");
            let capture = match operation {
                "prefix" => format!(
                    include_str!("test262_cases/save_rejection.js.in"),
                    needle = needle
                ),
                "expression" => format!(
                    include_str!("test262_cases/save_expression.js.in"),
                    needle = needle
                ),
                "await" => {
                    let expr = needle
                        .trim()
                        .strip_suffix(';')
                        .ok_or("expected a statement")?;
                    format!(
                        include_str!("test262_cases/await_rejection.js.in"),
                        expr = expr
                    )
                }
                _ => return Err("unsupported rejection probe".into()),
            };
            let check = format!(
                include_str!("test262_cases/check_rejection.js.in"),
                check = check
            );
            if needle.is_empty()
                || probes
                    .insert(
                        id,
                        Self {
                            needle,
                            capture,
                            check,
                        },
                    )
                    .is_some()
            {
                return Err("empty or duplicate rejection probe".into());
            }
        }
        Ok(probes)
    }
}

/// Include every sibling name so a loader can distinguish an absent file
/// from one the guest may not read.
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
        // Only proposals below Stage 4 belong here. Test262's features.txt
        // can lag TC39, as it does for text imports, iterator join, Intl locale
        // info, era and month codes, and number format v3 at this pin.
        // https://github.com/tc39/proposals/tree/442c38c9d02aafadd1e2cb43416c777427adf121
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

/// The verdict always comes from the unmodified subject. Change only
/// the disputed operation or assertion in an independent control and
/// count the results, including detached callbacks.
fn witness(path: &str, variant: &str, code: &str) -> Result<Option<(String, String)>> {
    let (needle, opposite, count) = match (path, variant) {
        // The block function replaces the implicit arguments binding but
        // preserves an explicit parameter. Once the pin includes tc39/test262#5112,
        // remove this control, its INVALID_TEST row and merged_corrections entry.
        ("annexB/language/function-code/block-decl-func-skip-arguments.js", "sloppy") => (
            "  }\n  assert.sameValue(arguments.toString(), \"[object Arguments]\");",
            include_str!("test262_cases/witness.raw.js"),
            3,
        ),
        ("staging/sm/async-functions/inner-caller.js", "strict") => (
            "var inner = g();\n  assert.sameValue(inner, null);",
            include_str!("test262_cases/witness_type_error.raw.js"),
            2,
        ),
        (
            "staging/explicit-resource-management/async-disposable-stack-disposed-getter.js",
            "sloppy" | "strict",
        ) => (
            "stack.dispose();",
            include_str!("test262_cases/witness_dispose.raw.js"),
            1,
        ),
        (
            "staging/explicit-resource-management/await-using-in-async-generator-body.js",
            "sloppy" | "strict",
        ) => (
            "assert.sameValue(result.value, 1)",
            include_str!("test262_cases/witness_result.raw.js"),
            1,
        ),
        _ => return Ok(None),
    };
    if code.matches(needle).count() != count || code.contains("$witnesses") {
        return Err("conflict control no longer matches the pinned source".into());
    }
    // Inserting at the end of the frontmatter preserves the strict directive.
    let control = code
        .replacen("---*/", "---*/\nvar $witnesses = 0;", 1)
        .replace(needle, opposite);
    Ok(Some((control, count.to_string())))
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
    suite: &mut Plan,
    support: &Support,
    path: &str,
    source: &str,
    harness: &Files,
    directory: Option<&Directory>,
    probe: Option<Probe>,
) -> Result<()> {
    let meta = Metadata::parse(source)?;
    let shell = Shell::for_script(path);
    let mut missing =
        support.missing_in(meta.esid, &meta.features, &meta.locales, meta.frontmatter)?;
    if missing.is_none() && meta.expected == "ok" {
        missing = skipped_checks_with(meta.body, &meta.flags, shell.setup)?;
        // Only an explicit count of successful harness assertions can
        // replace this static warning. Guard and method vetoes still apply.
        if shell.counted == missing.as_deref() && !shell.check.is_empty() {
            missing = None;
        }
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
    let mut context = vec![can_block.as_bytes()];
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
    shell.install(&mut context);
    if let Some(directory) = directory {
        for (file, bytes) in &directory.fixtures {
            context.extend([file.as_bytes(), bytes.as_slice()]);
        }
        if path == "language/module-code/instn-iee-err-circular-as.js" {
            context.extend([
                b"./instn-iee-err-circular.js".as_slice(),
                &harness[CIRCULAR],
            ]);
        }
        context.extend([b"module-directory".as_slice(), directory.names.as_bytes()]);
    }
    // A Script may import the original file with the Module goal.
    // The strict execution directive belongs to the Script only.
    if meta.features.contains(&"dynamic-import") && !meta.flags.contains(&"module") {
        context.extend([b"module-self".as_slice(), source.as_bytes()]);
    }
    // Test262 specifies relative files. These grammar and evaluation tests
    // also stringify values as bare specifiers. Give them real, inert
    // modules so discarded promises settle without hiding any rejection.
    let bare: &[&str] = match path {
        "language/expressions/dynamic-import/assignment-expression/unary-expr.js" => {
            &["true", "undefined", "object", "NaN", "-1"]
        }
        "language/expressions/dynamic-import/import-attributes/2nd-param-evaluation-sequence.js" => {
            &["1"]
        }
        "language/module-code/top-level-await/syntax/await-expr-dyn-import.js" => &["foo"],
        _ if path.starts_with("language/expressions/dynamic-import/syntax/valid/") => {
            &["", "[object Promise]"]
        }
        _ => &[],
    };
    for name in bare {
        context.extend([b"module-empty".as_slice(), name.as_bytes()]);
    }
    if probe.is_some() {
        context.extend([
            b"harness/marker.js".as_slice(),
            include_bytes!("test262_cases/marker.js"),
        ]);
    }
    for &variant in meta.variants() {
        let strict;
        let code = if variant == "strict" {
            strict = format!(include_str!("test262_cases/strict.js.in"), source = source);
            &strict
        } else {
            source
        };
        let mut parts = vec![code.as_bytes(), name.as_bytes()];
        let replay;
        let conflict = witness(path, variant, code)?;
        let (mode, expected) = if let Some((control, count)) = &conflict {
            if probe.is_some()
                || !matches!(mode, "script" | "async-script")
                || meta.expected != "ok"
                || missing.is_some()
            {
                return Err("invalid conflict control".into());
            }
            parts.extend([control.as_bytes(), count.as_bytes()]);
            (
                if asynchronous {
                    "async-witness"
                } else {
                    "witness"
                },
                "ok",
            )
        } else if let Some(probe) = &probe {
            if !matches!(mode, "script" | "async-script")
                || meta.expected != "ok"
                || code.matches(&probe.needle).count() != 1
            {
                return Err("rejection probe no longer matches the pinned source".into());
            }
            replay = code.replace(&probe.needle, &probe.capture);
            parts.extend([replay.as_bytes(), probe.check.as_bytes()]);
            let mode = if asynchronous {
                "async-rejection"
            } else {
                "rejection"
            };
            (mode, "ok checked-rejection")
        } else {
            (mode, meta.expected.as_str())
        };
        parts.extend_from_slice(&context);
        suite.add(
            mode,
            &parts,
            format!("{path}:{variant}"),
            expected,
            missing.as_deref(),
            meta.requirement(),
        )?;
    }
    Ok(())
}

/// Each required execution is an independent case. A negative must fail in
/// the named phase with the named exception, never with a harness or VM error.
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let license = args.next().ok_or("missing license")?;
    let dir = args.next().ok_or("missing inventory output")?;
    let count = args
        .next()
        .ok_or("missing case count")?
        .to_str()
        .ok_or("invalid count")?
        .parse::<usize>()?;
    let page = args
        .next()
        .ok_or("missing page size")?
        .to_str()
        .ok_or("invalid size")?
        .parse::<usize>()?;
    let root = Path::new(&license).parent().ok_or("missing suite root")?;
    let mut harness = Files::new();
    for name in files(&root.join("harness"))? {
        let key = format!("harness/{name}");
        let bytes = fs::read(root.join(&key))?;
        harness.insert(key, bytes);
    }

    let test = root.join("test");
    harness.insert(CIRCULAR.to_owned(), fs::read(test.join(CIRCULAR))?);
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
    fs::create_dir_all(&dir)?;
    let support = Support::probe(
        fs::File::create(Path::new(&dir).join("support.tsv"))?,
        fs::File::create(Path::new(&dir).join("languages.tsv"))?,
    )?;
    let mut suite = Plan {
        grades: BufWriter::new(File::create(Path::new(&dir).join("cases.tsv"))?),
        count: 0,
        page,
        offsets: Vec::new(),
        data: Vec::new(),
        parts: BTreeMap::new(),
        files: args,
    };
    let mut probes = Probe::inventory()?;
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
            probes.remove(path.as_str()),
        )
        .map_err(|error| format!("{path}: {error}"))?;
    }
    if !probes.is_empty() {
        return Err("unknown rejection probe".into());
    }
    suite.flush()?;
    suite.grades.flush()?;
    if suite.count != count || suite.files.next().is_some() {
        return Err("case count differs from BUILD.bazel".into());
    }
    Ok(())
}
