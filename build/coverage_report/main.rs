//! Reconcile a full LLVM export with --empty-profile maps of the same objects
//! and of the interpreter archives alone.
//! Report distinct mapped lines or LCOV branch outcomes in interpreter libraries.
//! Keep LLVM's grouped metrics separate from the underlying detail records.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;
use std::str::SplitWhitespace;

use jillclimb_coverage::{declaration_seal, declaration_source, sha256};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(PartialEq)]
enum Metric {
    Lines,
    Branches,
}

struct Source {
    interpreter: bool,
    physical: usize,
    bodyless: bool,
    measured: Option<Measurement>,
}

impl Source {
    fn inventory(root: &Path, evidence: &Path) -> Result<BTreeMap<String, Self>> {
        let mut libraries = BTreeSet::new();
        for label in fs::read_to_string(evidence.join("roots.txt"))?.lines() {
            let (package, file) = label
                .strip_prefix("//")
                .and_then(|s| s.split_once(':'))
                .ok_or("expected a local Bazel source label")?;
            if !libraries.insert(format!("{package}/{file}")) {
                return Err(format!("duplicate library source {label}").into());
            }
        }
        if libraries.is_empty() {
            return Err("empty interpreter inventory".into());
        }
        let mut sources = BTreeMap::new();
        for path in fs::read_to_string(evidence.join("tracked.txt"))?.lines() {
            if !path.ends_with(".rs")
                || path.split('/').any(|p| matches!(p, "" | "." | ".."))
                || !path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
            {
                return Err(format!("invalid tracked source {path:?}").into());
            }
            let text = fs::read_to_string(root.join(path))?;
            let interpreter = libraries.remove(path);
            let no_std = text
                .lines()
                .take_while(|s| s.is_empty() || s.starts_with("//") || s.starts_with("#!["))
                .any(|s| s == "#![no_std]");
            // These host-side linker inputs deliberately avoid std so
            // it cannot supply a panic handler.
            let probe = matches!(
                path,
                "build/panic_check/controls/lib.rs"
                    | "build/panic_check/witness.rs"
                    | "build/panic_check/wasm_probe/lib.rs"
                    | "build/panic_check/bridge_probe/lib.rs"
            );
            if probe && interpreter {
                return Err(format!("panic link probe in interpreter inventory: {path}").into());
            }
            if (interpreter || probe) != no_std {
                return Err(format!("Bazel inventory disagrees with #![no_std] in {path}").into());
            }
            let source = Self {
                interpreter,
                physical: text.lines().count(),
                bodyless: interpreter && declaration_source(&text),
                measured: None,
            };
            if sources.insert(path.to_owned(), source).is_some() {
                return Err(format!("duplicate tracked source {path}").into());
            }
        }
        if let Some(file) = libraries.first() {
            return Err(format!("untracked library {file}").into());
        }
        Ok(sources)
    }
}

struct Measurement {
    lines: Vec<Option<bool>>,
    starts: BTreeSet<usize>,
    branches: Branches,
    archive: Option<Archive>,
    summary: Summary,
}

#[derive(Default)]
struct Archive {
    lines: u64,
    branches: u64,
    grouped_branches: u64,
    unmapped_branch: bool,
}

/// LLVM numbers pairs and their two outcomes independently on each source
/// line. Keep the full order, including both outcomes of an unentered pair.
#[derive(Default)]
struct Branches {
    by_line: BTreeMap<usize, Vec<bool>>,
    counts: Counts,
    unmapped: bool,
}

impl Branches {
    /// A positive counter without corresponding execution evidence needs
    /// reconciliation with the full LLVM maps before it can earn credit.
    fn supported(&self, lines: &[Option<bool>], summary: Summary) -> bool {
        if self.counts != summary.branches {
            return false;
        }
        if self.counts.covered == 0 {
            return true;
        }
        for metric in [
            summary.regions,
            summary.functions,
            summary.instances,
            summary.lines,
        ] {
            if metric.covered == 0 {
                return false;
            }
        }
        for (&line, outcomes) in &self.by_line {
            if outcomes.contains(&true) && lines[line - 1] != Some(true) {
                return false;
            }
        }
        true
    }

    fn write_missed(&self, out: &mut impl Write) -> io::Result<()> {
        let mut separator = "";
        for (line, outcomes) in &self.by_line {
            for (index, hit) in outcomes.iter().enumerate() {
                if !hit {
                    write!(out, "{separator}{line}:{}:{index}", index / 2)?;
                    separator = ",";
                }
            }
        }
        if separator.is_empty() {
            write!(out, "-")?;
        }
        Ok(())
    }
}

/// Counts after LLVM groups function instantiations. Overlapping source lines
/// may be counted several times. Complementary hits can be lost when LLVM
/// takes the maximum number of covered lines over several instantiations.
#[derive(Default, Clone, Copy, PartialEq)]
struct Summary {
    lines: Counts,
    regions: Counts,
    functions: Counts,
    instances: Counts,
    branches: Counts,
}

impl Summary {
    fn parse(mut fields: SplitWhitespace<'_>) -> Result<Self> {
        let summary = Self {
            regions: Counts::parse(&mut fields)?,
            functions: Counts::parse(&mut fields)?,
            instances: Counts::parse(&mut fields)?,
            lines: Counts::parse(&mut fields)?,
            branches: Counts::parse(&mut fields)?,
        };
        if fields.next().is_some() {
            return Err("unexpected llvm-cov report column".into());
        }
        Ok(summary)
    }

    fn accumulate(&mut self, other: Self) -> Result<()> {
        self.lines.add(other.lines)?;
        self.regions.add(other.regions)?;
        self.functions.add(other.functions)?;
        self.instances.add(other.instances)?;
        self.branches.add(other.branches)
    }

    fn write(self, out: &mut impl Write, lines: Counts) -> io::Result<()> {
        for counts in [
            lines,
            self.lines,
            self.regions,
            self.functions,
            self.instances,
            self.branches,
        ] {
            write!(out, "\t{}\t{}", counts.covered, counts.total)?;
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Counts {
    covered: u64,
    total: u64,
}

impl Counts {
    fn parse(fields: &mut SplitWhitespace<'_>) -> Result<Self> {
        let total: u64 = fields.next().ok_or("missing LLVM total")?.parse()?;
        let missed = fields.next().ok_or("missing LLVM missed count")?.parse()?;
        let covered = total
            .checked_sub(missed)
            .ok_or("LLVM missed count exceeds total")?;
        let display = fields.next().ok_or("missing LLVM display percentage")?;
        let valid = if total == 0 {
            display == "-"
        } else {
            let percentage: f64 = display
                .strip_suffix('%')
                .ok_or("missing percent sign")?
                .parse()?;
            (0.0..=100.0).contains(&percentage)
        };
        if !valid {
            return Err("unexpected llvm-cov report format".into());
        }
        Ok(Self { covered, total })
    }

    fn add(&mut self, other: Self) -> Result<()> {
        self.total = self
            .total
            .checked_add(other.total)
            .ok_or("coverage count overflow")?;
        self.covered = self
            .covered
            .checked_add(other.covered)
            .ok_or("coverage count overflow")?;
        Ok(())
    }

    fn above_target(self) -> bool {
        u128::from(self.covered) * 100 > u128::from(self.total) * 99
    }
}

/// The pinned LCOV exporter emits complete file records in source order.
/// Read one file at a time, checking the mapping against the all-zero export.
struct Trace<'a> {
    profile: &'a str,
    control: &'a str,
}

impl<'a> Trace<'a> {
    fn field(&mut self, key: &str) -> Result<(&'a str, &'a str)> {
        let take = |input: &mut &'a str| -> Result<&'a str> {
            let (value, tail) = input
                .strip_prefix(key)
                .and_then(|s| s.split_once('\n'))
                .ok_or_else(|| format!("expected LCOV {key} in both exports"))?;
            *input = tail;
            Ok(value)
        };
        Ok((take(&mut self.profile)?, take(&mut self.control)?))
    }

    fn same(&mut self, key: &str) -> Result<&'a str> {
        let (actual, empty) = self.field(key)?;
        if actual != empty {
            return Err(format!("LCOV {key} differs from the empty-profile control").into());
        }
        Ok(actual)
    }

    fn summary(&mut self, total_key: &str, covered_key: &str) -> Result<Counts> {
        let total = self.same(total_key)?.parse()?;
        let (count, empty) = self.field(covered_key)?;
        let covered = count.parse()?;
        if covered > total || empty != "0" {
            return Err(format!("invalid LCOV {covered_key}").into());
        }
        Ok(Counts { covered, total })
    }

    fn branches(&mut self, lines: &[Option<bool>]) -> Result<Branches> {
        let mut branches = Branches::default();
        let mut previous = 0;
        while let Some(row) = self.profile.strip_prefix("BRDA:") {
            let line = pair(row)?.0.parse::<usize>()?;
            if !(1..=lines.len()).contains(&line) || line < previous {
                return Err("invalid LCOV branch line".into());
            }
            // A multiline pattern can start before its first DA entry. LCOV
            // omits the end location, so retain the pair for a span audit.
            branches.unmapped |= lines[line - 1].is_none();
            previous = line;
            let outcomes = branches.by_line.entry(line).or_default();
            let mut counts = [None; 2];
            for (offset, count) in counts.iter_mut().enumerate() {
                let (actual, empty) = self.field("BRDA:")?;
                let id = format!("{line},{},{},", outcomes.len() / 2, outcomes.len() + offset);
                if empty.strip_prefix(&id) != Some("-") {
                    return Err("invalid LCOV branch control".into());
                }
                let value = actual
                    .strip_prefix(&id)
                    .ok_or("invalid LCOV branch identity")?;
                if value != "-" {
                    // LLVM 22's LCOV exporter renders these as unsigned int.
                    let parsed = value.parse::<u32>()?;
                    if parsed.to_string() != value {
                        return Err("invalid LCOV branch count".into());
                    }
                    *count = Some(parsed);
                }
            }
            let hits = match counts {
                [None, None] => [false, false],
                [Some(a), Some(b)] if a != 0 || b != 0 => [a != 0, b != 0],
                _ => return Err("inconsistent LCOV branch pair".into()),
            };
            for hit in hits {
                outcomes.push(hit);
                branches.counts.total += 1;
                branches.counts.covered += u64::from(hit);
            }
        }
        Ok(branches)
    }

    fn details(&mut self, physical: usize) -> Result<Measurement> {
        let mut names = Vec::new();
        let mut starts = BTreeSet::new();
        while self.profile.starts_with("FN:") {
            let (start, name) = pair(self.same("FN:")?)?;
            let line = start.parse()?;
            if name.is_empty() || !(1..=physical).contains(&line) {
                return Err("invalid LCOV function".into());
            }
            names.push(name);
            starts.insert(line);
        }
        let mut instances = Counts::default();
        for name in names {
            let (actual, empty) = self.field("FNDA:")?;
            let (count, called) = pair(actual)?;
            if called != name || pair(empty)? != ("0", name) {
                return Err("invalid LCOV function count".into());
            }
            instances.total += 1;
            instances.covered += u64::from(count.parse::<u64>()? != 0);
        }
        let functions = self.summary("FNF:", "FNH:")?;
        let mut lines = vec![None; physical];
        let mut previous = 0;
        while self.profile.starts_with("DA:") {
            let (actual, empty) = self.field("DA:")?;
            let (id, count) = pair(actual)?;
            let line = id.parse::<usize>()?;
            if line <= previous || line > physical || pair(empty)? != (id, "0") {
                return Err(format!("invalid LCOV line {id}").into());
            }
            previous = line;
            lines[line - 1] = Some(count.parse::<u64>()? != 0);
        }
        let details = self.branches(&lines)?;
        let branches = self.summary("BRF:", "BRH:")?;
        let grouped = self.summary("LF:", "LH:")?;
        if self.profile != "end_of_record\n" || self.control != "end_of_record\n" {
            return Err("expected LCOV end_of_record".into());
        }
        if (grouped.total != 0 && previous == 0) || functions.total > instances.total {
            return Err("missing LCOV details".into());
        }
        let summary = Summary {
            lines: grouped,
            regions: Counts::default(),
            functions,
            instances,
            branches,
        };
        Ok(Measurement {
            lines,
            starts,
            branches: details,
            archive: None,
            summary,
        })
    }

    fn measure(&mut self, physical: usize) -> Result<Measurement> {
        let map = self.details(physical)?;
        // With unified LCOV, two instantiations can cover opposite outcomes
        // of one decision. BRH reports the group maximum, even if BRF equals
        // the number of detail rows. Preserve that ambiguity for reporting.
        let Summary {
            instances,
            functions,
            branches,
            ..
        } = map.summary;
        let counts = map.branches.counts;
        let complementary = instances.covered > functions.covered && branches.covered != 0;
        if branches.total > counts.total
            || branches.covered > counts.covered
            || (branches.total == counts.total && branches != counts && !complementary)
        {
            return Err("missing LCOV details".into());
        }
        Ok(map)
    }
}

/// Check successful restores separately from guest execution and error tests.
/// Never let a newly hit outcome pay for a newly missed one.
#[derive(Default)]
struct Review {
    readers: BTreeMap<String, Reader>,
    shared: BTreeSet<String>,
    lines: Counts,
    branches: Counts,
    failed: bool,
}

impl Review {
    fn parse(text: &str) -> Result<Self> {
        let mut review = Self::default();
        let mut reader = None;
        for line in text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            if let Some(shared) = line.strip_prefix("shared ") {
                let mut words = justified(shared)?;
                let module = words.next().ok_or("missing shared module")?;
                if words.clone().next().is_none() {
                    return Err(format!("missing shared function: {line}").into());
                }
                for name in words {
                    if !review.shared.insert(format!("{module}::{name}")) {
                        return Err(format!("duplicate shared helper {module}::{name}").into());
                    }
                }
                reader = None;
            } else if line.starts_with(' ') {
                let name = reader.ok_or("exclusion outside a reader")?;
                let entry = review.readers.get_mut(name).ok_or("unknown reader")?;
                for key in justified(line)? {
                    if !entry.allowed.insert(key.to_owned()) {
                        return Err(format!("duplicate exclusion {name} {key}").into());
                    }
                }
            } else {
                let (name, stamp) = line.split_once(' ').unwrap_or((line, ""));
                let entry = Reader {
                    stamp: stamp.to_owned(),
                    ..Reader::default()
                };
                if review.readers.insert(name.to_owned(), entry).is_some() {
                    return Err(format!("duplicate reader {line}").into());
                }
                reader = Some(name);
            }
        }
        Ok(review)
    }

    fn file(&mut self, module: &str, source: &[&str], map: &Measurement) -> Result<()> {
        // Use rustfmt's item indentation rather than counting braces in strings,
        // macros or comments. Check the resulting starts against the compiler.
        let mut functions = Vec::new();
        let mut totals = BTreeMap::new();
        let mut derives = snapshot_derives(source.iter().copied()).peekable();
        for (start, line) in source.iter().enumerate() {
            // Snapshot's generated reader is mapped to the type and its
            // members. The writer stays on the derive attribute.
            let derived = derives.next_if_eq(&start).is_some();
            let (prefix, tail) = if derived {
                line.split_once("struct ")
                    .or_else(|| line.split_once("enum "))
                    .ok_or_else(|| format!("{module}: cannot locate Snapshot type: {line}"))?
            } else if let Some(item) = line.split_once("fn ") {
                item
            } else {
                continue;
            };
            if !prefix
                .split_whitespace()
                .all(|s| matches!(s, "pub" | "async" | "const") || s.starts_with("pub("))
            {
                continue;
            }
            let Some(name) = tail
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
            else {
                continue;
            };
            let indent = line.len() - line.trim_start().len();
            let mut body = false;
            for (index, row) in source.iter().enumerate().skip(start) {
                body |= row.contains('{');
                if !body && row.ends_with(';') {
                    break; // Trait declaration without a body.
                }
                if row.get(indent..) == Some("}") || (index == start && row.ends_with('}')) {
                    let count = totals.entry(name).or_insert(0);
                    *count += 1;
                    functions.push((start, index, name, *count, derived));
                    break;
                }
            }
        }
        let mut classified = vec![false; source.len()];
        for (start, end, name, ordinal, derived) in functions {
            classified[start..=end].fill(true);
            let mut id = format!("{module}::{name}");
            if totals[name] > 1 {
                id.push_str(&format!("@{ordinal}"));
            }
            self.function(&id, start, &source[start..=end], map, derived)?;
        }
        for (index, hit) in map.lines.iter().enumerate() {
            if *hit == Some(true) && !classified[index] {
                return Err(format!("{module}:{}: unrecognized executed code", index + 1).into());
            }
        }
        Ok(())
    }

    fn function(
        &mut self,
        id: &str,
        start: usize,
        body: &[&str],
        map: &Measurement,
        derived: bool,
    ) -> Result<()> {
        let mut lines = Counts::default();
        let mut branches = Counts::default();
        let mut missed = BTreeMap::new();
        for (offset, text) in body.iter().enumerate() {
            let number = start + offset + 1;
            if let Some(hit) = map.lines[number - 1] {
                lines.total += 1;
                lines.covered += u64::from(hit);
                if !hit {
                    missed.insert(offset.to_string(), (number, text.trim()));
                }
            }
            if let Some(outcomes) = map.branches.by_line.get(&number) {
                for (index, hit) in outcomes.iter().enumerate() {
                    branches.total += 1;
                    branches.covered += u64::from(*hit);
                    if !hit {
                        missed.insert(format!("{offset}:{index}"), (number, text.trim()));
                    }
                }
            }
        }

        // New decoders must be visible even when no fixture calls them.
        // Other new helpers enter review when a restore reaches only part of them.
        let dedicated = derived || body.iter().copied().any(reader_marker);
        if self.shared.remove(id) {
            if dedicated || self.readers.contains_key(id) {
                return Err(format!("{id}: a reader cannot be excluded as a shared helper").into());
            }
            if lines.covered == 0 || missed.is_empty() {
                return Err(format!("{id}: stale shared helper review").into());
            }
            return Ok(());
        }
        let known = self.readers.contains_key(id);
        if !known && !dedicated && (missed.is_empty() || lines.covered == 0) {
            return Ok(());
        }
        if !map.starts.contains(&(start + 1)) || lines.total == 0 {
            return Err(format!("{id}: no function or line map").into());
        }
        self.lines.add(lines)?;
        self.branches.add(branches)?;
        let Reader { stamp, mut allowed } = self.readers.remove(id).unwrap_or_default();
        if !known {
            eprintln!("{id}: unreviewed restore function; add it to restore.txt");
            self.failed = true;
        }
        let expected = if missed.is_empty() {
            String::new()
        } else {
            fingerprint(body)
        };
        if stamp != expected {
            eprintln!("{id}: recheck exclusions against the current function: {id} {expected}");
            self.failed = true;
        }
        for (key, (number, text)) in missed {
            if !allowed.remove(&key) {
                eprintln!("{id} line {number} ({key}): uncovered: {text}");
                self.failed = true;
            }
        }
        if !allowed.is_empty() {
            eprintln!("{id}: stale exclusions: {allowed:?}");
            self.failed = true;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Reader {
    stamp: String,
    allowed: BTreeSet<String>,
}

// Also scan unlinked sources: an unused derive may have no LLVM map.
fn snapshot_derives<'a>(lines: impl Iterator<Item = &'a str>) -> impl Iterator<Item = usize> {
    let mut in_derive = false;
    let mut snapshot = false;
    lines.enumerate().filter_map(move |(index, line)| {
        let code = line.split("//").next()?.trim();
        if in_derive || code.starts_with("#[derive(") {
            snapshot |= code
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == "Snapshot");
            in_derive = !code.ends_with(")]");
        } else if !code.is_empty() && !code.starts_with("#[") && std::mem::take(&mut snapshot) {
            return Some(index);
        }
        None
    })
}

fn reader_marker(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or_default();
    [
        "Decoder<",
        "Traversal<",
        ": Reader",
        ": CacheReader",
        "Upgrade",
        "fn read_snapshot",
        "fn validate_snapshot",
        "fn restore_",
        "fn upgrade_",
        "fn migrate",
    ]
    .iter()
    .any(|s| code.contains(s))
}

// FNV-1a guards against accidentally reusing an offset after editing its
// function. Moving the whole function leaves the review intact.
fn fingerprint(body: &[&str]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in body.join("\n").bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn justified(line: &str) -> Result<SplitWhitespace<'_>> {
    let (keys, reason) = line
        .split_once('|')
        .ok_or_else(|| format!("missing justification: {line}"))?;
    if keys.trim().is_empty() || reason.trim().is_empty() {
        return Err(format!("empty exclusion or justification: {line}").into());
    }
    Ok(keys.split_whitespace())
}

fn check_restore(root: &Path, evidence: &Path) -> Result<ExitCode> {
    let mut review = Review::parse(&fs::read_to_string(
        root.join("tests/suites/compatibility/restore.txt"),
    )?)?;
    let mut seen = BTreeSet::new();
    read_maps(
        File::open(evidence.join("restore.lcov"))?,
        File::open(evidence.join("restore-empty.lcov"))?,
        |path, mut trace| {
            let path = Path::new(path);
            let relative = path
                .strip_prefix(root)
                .unwrap_or(path)
                .strip_prefix("jillclimb/runtime")?;
            if !seen.insert(root.join(path)) {
                return Err(format!("duplicate LLVM source {}", path.display()).into());
            }
            let file = relative.to_str().ok_or("non-UTF8 source path")?;
            let module = file.strip_suffix("/lib.rs").unwrap_or(file);
            let text = fs::read_to_string(root.join(path))?;
            let source: Vec<_> = text.lines().collect();
            // Grouped file summaries include other generic instantiations and
            // unrelated routines. Compare individual outcomes with the empty map.
            let map = trace
                .details(source.len())
                .map_err(|e| format!("{file}: {e}"))?;
            review.file(module, &source, &map)
        },
    )?;
    // A decoder in a new crate might not even be linked into the test.
    // Neither export would then contain its file.
    let mut pending = vec![root.join("jillclimb/runtime")];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") && !seen.contains(&path) {
                let source = fs::read_to_string(&path)?;
                if source.lines().any(reader_marker)
                    || snapshot_derives(source.lines()).next().is_some()
                {
                    return Err(format!("unmapped reader source: {}", path.display()).into());
                }
            }
        }
    }
    for id in review.readers.keys().chain(&review.shared) {
        eprintln!("{id}: stale review or missing source map");
        review.failed = true;
    }
    let Review {
        lines,
        branches,
        failed,
        ..
    } = review;
    if lines.covered == 0 || branches.covered == 0 {
        return Err("missing restore execution or branch instrumentation".into());
    }
    println!(
        "restore_only (raw): {}/{} lines, {}/{} branch outcomes",
        lines.covered, lines.total, branches.covered, branches.total
    );
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn pair(value: &str) -> Result<(&str, &str)> {
    Ok(value.split_once(',').ok_or("missing LCOV separator")?)
}

fn record(reader: &mut impl BufRead) -> io::Result<String> {
    let mut text = String::new();
    while reader.read_line(&mut text)? > 0 && !text.ends_with("\nend_of_record\n") {}
    Ok(text)
}

fn read_maps(
    profile: File,
    control: File,
    mut visit: impl FnMut(&str, Trace<'_>) -> Result<()>,
) -> Result<()> {
    let mut profile = BufReader::new(profile);
    let mut control = BufReader::new(control);
    loop {
        let profile = record(&mut profile)?;
        let control = record(&mut control)?;
        if profile.is_empty() && control.is_empty() {
            return Ok(());
        }
        let mut trace = Trace {
            profile: &profile,
            control: &control,
        };
        let file = trace.same("SF:")?;
        visit(file, trace)?;
    }
}

fn measure(sources: &mut BTreeMap<String, Source>, evidence: &Path) -> Result<()> {
    let profile = File::open(evidence.join("coverage.lcov"))?;
    let control = File::open(evidence.join("empty.lcov"))?;
    read_maps(profile, control, |file, mut trace| {
        let source = sources
            .get_mut(file)
            .ok_or_else(|| format!("unrecognized LLVM source {file:?}"))?;
        if source.measured.is_some() {
            return Err(format!("duplicate LLVM source {file}").into());
        }
        let measurement = trace
            .measure(source.physical)
            .map_err(|e| format!("{file}: {e}"))?;
        source.measured = Some(measurement);
        Ok(())
    })?;
    let report = fs::read_to_string(evidence.join("llvm-report.txt"))?;
    reconcile(sources, &report)?;
    check_archives(
        sources,
        BufReader::new(File::open(evidence.join("archive.lcov"))?),
    )
}

/// A linked binary may omit unused library code. Every archived line,
/// function start and branch pair must survive the combined export.
fn check_archives(sources: &mut BTreeMap<String, Source>, mut input: impl BufRead) -> Result<()> {
    loop {
        let text = record(&mut input)?;
        if text.is_empty() {
            break;
        }
        // The control validator checks that every execution count is zero.
        let mut trace = Trace {
            profile: &text,
            control: &text,
        };
        let name = trace.same("SF:")?;
        let source = sources
            .get_mut(name)
            .filter(|s| s.interpreter)
            .ok_or_else(|| format!("unexpected interpreter archive source {name}"))?;
        let measurement = source
            .measured
            .as_mut()
            .ok_or_else(|| format!("missing archived library {name}"))?;
        if measurement.archive.is_some() {
            return Err(format!("repeated archive source {name}").into());
        }
        let baseline = trace
            .measure(source.physical)
            .map_err(|e| format!("{name}: {e}"))?;
        if let Some(line) = baseline.starts.difference(&measurement.starts).next() {
            return Err(format!("lost archived function start at {name}:{line}").into());
        }
        let mut total = 0;
        for (offset, entry) in baseline.lines.iter().enumerate() {
            if entry.is_some() {
                if measurement.lines[offset].is_none() {
                    return Err(format!("lost archived line at {name}:{}", offset + 1).into());
                }
                total += 1;
            }
        }
        for (line, outcomes) in &baseline.branches.by_line {
            if measurement
                .branches
                .by_line
                .get(line)
                .is_none_or(|v| v.len() < outcomes.len())
            {
                return Err(format!("lost archived branch at {name}:{line}").into());
            }
        }
        measurement.archive = Some(Archive {
            lines: total,
            branches: baseline.branches.counts.total,
            grouped_branches: baseline.summary.branches.total,
            unmapped_branch: baseline.branches.unmapped,
        });
    }
    Ok(())
}

/// llvm-cov report strips the common directory prefix. Recover only that
/// prefix, never match by basename, and reconcile hosts as well as libraries.
fn reconcile(sources: &mut BTreeMap<String, Source>, report: &str) -> Result<()> {
    let mut mapped = BTreeMap::new();
    for (path, source) in sources {
        if let Some(measurement) = &mut source.measured {
            mapped.insert(path.as_str(), measurement);
        }
    }
    let (&first, _) = mapped.first_key_value().ok_or("no LLVM source records")?;
    let (&last, _) = mapped.last_key_value().ok_or("no LLVM source records")?;
    let prefix = first
        .rmatch_indices('/')
        .map(|(offset, _)| &first[..=offset])
        .find(|p| last.starts_with(p))
        .unwrap_or("");
    let mut rows = report.lines();
    let header = "Filename Regions Missed Regions Cover Functions Missed Functions Executed \
        Instantiations Missed Insts. Executed Lines Missed Lines Cover Branches Missed Branches Cover";
    if !rows
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .eq(header.split_whitespace())
    {
        return Err("unexpected llvm-cov report header".into());
    }
    let mut totals = Summary::default();
    while let Some(row) = rows.next() {
        if row.bytes().all(|b| b == b'-') || row == "Files which contain no functions:" {
            continue;
        }
        let mut fields = row.split_whitespace();
        let name = fields.next().ok_or("missing LLVM filename")?;
        let summary = Summary::parse(fields)?;
        if name == "TOTAL" {
            if !mapped.is_empty() || summary != totals || rows.next().is_some() {
                return Err("incomplete or inconsistent LLVM report".into());
            }
            return Ok(());
        }
        let path = format!("{prefix}{name}");
        let measurement = mapped
            .remove(path.as_str())
            .ok_or_else(|| format!("unexpected llvm-cov report source {path}"))?;
        measurement.summary.regions = summary.regions;
        if measurement.summary != summary {
            return Err(format!("LCOV summaries disagree with llvm-cov report for {path}").into());
        }
        totals.accumulate(summary)?;
    }
    Err("missing llvm-cov report totals".into())
}

fn spans(out: &mut impl Write, lines: &[Option<bool>], level: Option<bool>) -> io::Result<()> {
    let mut offset = 0;
    let mut separator = "";
    for run in lines.chunk_by(|a, b| a == b) {
        let start = offset + 1;
        offset += run.len();
        if run.first() == Some(&level) {
            write!(out, "{separator}{start}")?;
            if offset != start {
                write!(out, "-{offset}")?;
            }
            separator = ",";
        }
    }
    if separator.is_empty() {
        write!(out, "-")?;
    }
    Ok(())
}

/// No blank map is evidence on its own. Only the collector can associate
/// the declaration sources with the empty objects it extracted. Recheck
/// the full sealed inventory and every original object and process profile.
fn declarations(
    root: &Path,
    dir: &Path,
    sources: &BTreeMap<String, Source>,
) -> Result<BTreeSet<String>> {
    let proof = dir.join("declarations.sha256");
    if !proof.try_exists()? {
        return Ok(BTreeSet::new());
    }
    let mut names = BTreeSet::new();
    for (path, source) in sources {
        if source.bodyless {
            if source.measured.is_some() {
                return Err(format!("declaration has a conflicting LLVM record: {path}").into());
            }
            names.insert(path.clone());
        }
    }
    if fs::read(proof)? != declaration_seal(root, dir, &names)? {
        return Err("declaration evidence changed".into());
    }
    let objects = fs::read_to_string(dir.join("objects.sha256"))?;
    let receipts = fs::read_to_string(dir.join("receipts.tsv"))?;
    let profiles = fs::read_to_string(dir.join("profiles.txt"))?;
    let mut inputs = Vec::new();
    for line in objects.lines() {
        inputs.push(line.split_once("  ").ok_or("invalid object digest")?);
    }
    let mut paths = profiles.lines();
    for receipt in receipts.lines().skip(1) {
        let (record, path) = receipt.rsplit_once('\t').ok_or("missing profile path")?;
        let (_, hash) = record.rsplit_once('\t').ok_or("missing profile digest")?;
        if paths.next() != Some(path) {
            return Err("mismatched profile inventory".into());
        }
        inputs.push((hash, path));
    }
    if objects.is_empty() || profiles.is_empty() || paths.next().is_some() {
        return Err("incomplete declaration evidence".into());
    }
    for batch in inputs.chunks(128) {
        let current = sha256(root, batch.iter().map(|(_, path)| path))?;
        let mut actual = str::from_utf8(&current)?.lines();
        for &(hash, path) in batch {
            if actual.next().and_then(|s| s.split_once("  ")) != Some((hash, path)) {
                return Err(format!("changed coverage input {path}").into());
            }
        }
        if actual.next().is_some() {
            return Err("unexpected coverage digest".into());
        }
    }
    Ok(names)
}

fn report(
    metric: Metric,
    sources: BTreeMap<String, Source>,
    declarations: &BTreeSet<String>,
    out: &mut impl Write,
) -> Result<ExitCode> {
    match metric {
        Metric::Lines => writeln!(
            out,
            "source\tstate\tphysical\tcovered\ttotal\tgrouped_covered\tgrouped_total\t\
            regions_covered\tregions_total\tfunctions_covered\tfunctions_total\t\
            instances_covered\tinstances_total\tbranches_covered\tbranches_total\tmissed\tunmapped\tarchive_total"
        )?,
        Metric::Branches => writeln!(
            out,
            "source\tstate\tbranches_covered\tbranches_total\tmissed_outcomes\tarchive_total"
        )?,
    }
    let mut grouped = Summary::default();
    let mut overall = Counts::default();
    let mut physical = 0usize;
    let mut archive_total = 0u64;
    let mut incomplete = false;
    let mut short_library = false;
    for (path, source) in sources {
        if !source.interpreter {
            continue;
        }
        physical = physical
            .checked_add(source.physical)
            .ok_or("source extent overflow")?;
        let mut lines = Counts::default();
        let measurement = source.measured.unwrap_or_else(|| Measurement {
            lines: vec![None; source.physical],
            starts: BTreeSet::new(),
            branches: Branches::default(),
            archive: None,
            summary: Summary::default(),
        });
        for hit in measurement.lines.iter().flatten() {
            lines.total += 1;
            lines.covered += u64::from(*hit);
        }
        let baseline = measurement.archive.unwrap_or_default();
        let (counts, archive) = match metric {
            Metric::Lines => (lines, baseline.lines),
            Metric::Branches => (measurement.branches.counts, baseline.branches),
        };
        let state = if declarations.contains(&path) {
            "no-executable-code"
        } else if lines.total == 0 {
            incomplete = true;
            "unmapped"
        } else if baseline.lines == 0 || (archive == 0 && counts.total != 0) {
            incomplete = true;
            "archive-unmapped"
        } else if counts.total == 0 {
            incomplete = true;
            "no-branch-data"
        } else if metric == Metric::Branches
            && (baseline.unmapped_branch || measurement.branches.unmapped)
        {
            incomplete = true;
            "branch-line-unmapped"
        } else if metric == Metric::Branches
            && (archive != baseline.grouped_branches
                || !measurement
                    .branches
                    .supported(&measurement.lines, measurement.summary))
        {
            // Grouped counts cannot establish which individual outcomes ran.
            incomplete = true;
            "ambiguous"
        } else if counts.above_target() {
            "above"
        } else {
            short_library = true;
            "short"
        };
        write!(out, "{path}\t{state}\t")?;
        match metric {
            Metric::Lines => {
                write!(out, "{}", source.physical)?;
                measurement.summary.write(out, counts)?;
                write!(out, "\t")?;
                spans(out, &measurement.lines, Some(false))?;
                write!(out, "\t")?;
                spans(out, &measurement.lines, None)?;
            }
            Metric::Branches => {
                write!(out, "{}\t{}\t", counts.covered, counts.total)?;
                measurement.branches.write_missed(out)?;
            }
        }
        writeln!(out, "\t{archive}")?;
        grouped.accumulate(measurement.summary)?;
        overall.add(counts)?;
        archive_total = archive_total
            .checked_add(archive)
            .ok_or("archive count overflow")?;
    }
    let (state, code) = if incomplete {
        ("incomplete", 2)
    } else if overall.above_target() && short_library {
        ("library-short", 1)
    } else if overall.above_target() {
        ("above", 0)
    } else {
        ("short", 1)
    };
    write!(out, "TOTAL\t{state}\t")?;
    match metric {
        Metric::Lines => {
            write!(out, "{physical}")?;
            grouped.write(out, overall)?;
            writeln!(out, "\t-\t-\t{archive_total}")?;
        }
        Metric::Branches => writeln!(
            out,
            "{}\t{}\t-\t{archive_total}",
            overall.covered, overall.total
        )?,
    }
    out.flush()?;
    Ok(ExitCode::from(code))
}

fn run() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (root, evidence, metric) = match args.as_slice() {
        [root, evidence] => (root, evidence, Metric::Lines),
        [root, evidence, mode] if mode == "--branches" => (root, evidence, Metric::Branches),
        [root, evidence, mode] if mode == "--restore" => {
            return check_restore(Path::new(root), Path::new(evidence));
        }
        _ => {
            return Err(
                "usage: coverage_report WORKSPACE_DIR EVIDENCE_DIR [--branches|--restore]".into(),
            );
        }
    };
    let evidence = Path::new(evidence);
    let root = Path::new(root);
    let mut sources = Source::inventory(root, evidence)?;
    measure(&mut sources, evidence)?;
    let declarations = declarations(root, evidence, &sources)?;
    report(metric, sources, &declarations, &mut io::stdout().lock())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("cannot evaluate coverage: {error}");
            ExitCode::from(3)
        }
    }
}
