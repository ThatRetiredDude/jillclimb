//! # Rust source coverage
//!
//! Use a clean 64-bit Linux checkout with the README's locked setup. Reserve
//! several GiB of disk space for the unfiltered exports. Run the following
//! from the checkout root. Keep the tree and Bazel outputs unchanged until
//! auditing finishes. The first build saves **uninstrumented** reporting tools.
//! The opt-in test build keeps the core-only transition and validation actions.
//!
//! ```sh
//! set -eu
//! evidence=$(mktemp -d)
//! echo "Writing coverage evidence to $evidence"
//! test -z "$(git status --porcelain)"
//! git rev-parse HEAD HEAD^{tree} > "$evidence/revision"
//! git ls-files -- '*.rs' > "$evidence/tracked.txt"
//! run=$(cat /proc/sys/kernel/random/uuid)
//! echo "$run" > "$evidence/run.txt"
//! bazel build //build/coverage:collect //build/coverage_report
//! cp bazel-bin/build/coverage/collect bazel-bin/build/coverage_report/coverage_report "$evidence/"
//! bazel query 'labels(crate_root, labels(lib, kind("_boundary", //...)))' > "$evidence/roots.txt"
//! objects='kind("^(rust_test|rust_binary|_boundary) rule$", //...) except attr(tags, "manual", //...)'
//! bazel query "$objects" > "$evidence/targets.txt"
//! bazel cquery --config=source_coverage --output=starlark \
//!   --starlark:file=build/coverage/inventory.star "$objects" > "$evidence/objects.tsv"
//! bazel build --config=source_coverage //build/toolchains:coverage_tools
//! cp bazel-bin/build/toolchains/coverage_tools.versions "$evidence/"
//! bazel test --nocache_test_results --config=source_coverage --invocation_id="$run" \
//!   --test_env=JILLCLIMB_COVERAGE_RUN="$run" --build_event_json_file="$evidence/events.json" //...
//! "$evidence/collect" "$evidence"
//! git rev-parse HEAD HEAD^{tree} | cmp - "$evidence/revision"
//! test -z "$(git status --porcelain)"
//! lines=0
//! branches=0
//! "$evidence/coverage_report" "$PWD" "$evidence" > "$evidence/lines.tsv" || lines=$?
//! "$evidence/coverage_report" "$PWD" "$evidence" --branches > "$evidence/branches.tsv" || branches=$?
//! echo "Line report exit $lines, branch report exit $branches"
//! test "$lines" = 0
//! test "$branches" = 0
//! ```
//!
//! Only use trusted builds. Preserve the Bazel transcript, events, test
//! outputs and original configured artifacts alongside the evidence. The
//! collector checks every Rust test action against its configured binary,
//! shard, invocation ID and sealed output files. Tests launching a first-party
//! program supply its runfile via `EMBEDDER` or name the corresponding variable
//! in `JILLCLIMB_TEST_PROGRAM`. A supplemental profile may select its own
//! configured test executable through `PROFILE_WORKER`. Every process, even
//! one sharing the parent build ID, needs its own PID and sealed raw profile.
//! The seal checks consistency. It cannot prove the authenticity of a
//! producer or prevent replacement of the whole output.
//!
//! Before reporting a result, independently reconcile the effective options,
//! Bazel graph, events, test logs, file digests and all process launches.
//! A child killed before entering the launcher leaves no receipt. For each
//! action compare the executed spawn/output sites in the parent's LLVM profile
//! with the child markers and raw files. Inspect nested launches too. Require
//! exact agreement for every child, including synthetic transport peers.
//! External lint runners must still pass. They do not emit Rust profiles.
//!
//! `members.tsv` and `objects.sha256` identify the executable and archive inputs.
//! The LCOV exports include all functions. `coverage.json` holds the global
//! file segments and summaries. To keep LLVM's JSON exporter within memory,
//! full function records are in `archive.json` and `functions/*/coverage.json`.
//! `functions/objects.tsv` assigns each executable to one partition by build
//! ID. Compare the partitions' `profiles.txt` files with the global list.
//! For shared function identities, require identical locations and add the
//! counters across partitions. Check the union and counts against global
//! FN/FNDA entries. Use the global summaries for grouped function and region
//! totals. Compare all these maps and `lines.tsv` against every first-party
//! source root. Report generic instantiations, physical lines outside the
//! maps, wholly unmapped sources and missing branch metrics.
//! The default report measures the union of mapped lines per source. The
//! separate branch report counts unmerged LCOV outcomes and lists misses
//! by line:pair:outcome. Require both reports. Each exits 0 for ratios strictly
//! above 99% overall and in every code-bearing library, 1 for a shortfall,
//! 2 for missing or ambiguous maps and 3 for rejected input.
//! The pinned stable Rust compiler currently emits no branch maps. Zero
//! outcomes cannot prove a library has no decisions. Keep branch coverage
//! unavailable in that case. Also withhold it when grouped summaries and
//! individual outcomes cannot be reconciled. Unmerged pairs keep distinct
//! counters at identical locations, including multiple instantiations.
//! Pair numbers are local to each line and export. Independently compare the
//! function records and file-level JSON by source span, retaining repeated
//! occurrences and folded branches absent from LCOV. Do not infer a source
//! branch percentage from LCOV alone. Multiline patterns can start outside
//! the mapped lines. A `branch-line-unmapped` row needs that span audit and
//! blocks the branch result without discarding the ordinary line report.
//! Bodyless trait libraries receive no percentage. The optional
//! `declarations.sha256` seal pairs each source with its complete archive.
//! Require the pinned metadata's remapped path, size, line count and file
//! hash to agree before sealing. Rust's MD5 is only a consistency check.
//! Keep the trusted, immutable build inputs, objects and raw profiles available
//! for verification by the reporter. A passing observed ratio still
//! requires an independent denominator audit. Run the uninstrumented build,
//! test and strict conformance profiles separately at the same revision.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use jillclimb_coverage::{
    Action, Raw, Result, declaration_seal, declaration_source, hex, metadata_agrees,
    profile_executable, sha256,
};

const TOOLS: &str = "bazel-bin/build/toolchains";
// LLVM assembles complete JSON documents in memory before writing them.
const EXECUTABLES_PER_EXPORT: usize = 16;

struct Target<'a> {
    label: &'a str,
    kind: &'a str,
    path: &'a str,
    short: &'a str,
    shards: usize,
    child: &'a str,
    id: String,
}

impl<'a> Target<'a> {
    fn parse(row: &'a str) -> Result<Self> {
        let [label, kind, _name, path, short, shards, child]: [&str; 7] = row
            .split('\t')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "expected seven columns in objects.tsv")?;
        let shards = shards.parse()?;
        if !matches!(kind, "test" | "library" | "host" | "interpreter")
            || (kind == "test") != (shards != 0)
            || (kind == "library") != path.ends_with(".rlib")
            || !path.starts_with("bazel-out/")
            || !relative(path)
            || !relative(short)
            || !path.ends_with(&format!("/bin/{short}"))
        {
            return Err(format!("invalid inventory for {label}").into());
        }
        let id = if kind == "library" {
            String::new()
        } else {
            let note = checked(llvm("llvm-objcopy").args([
                "-O",
                "binary",
                "--only-section=.note.gnu.build-id",
                path,
                "-",
            ]))?;
            if note.len() != 36 || note[..16] != *b"\x04\0\0\0\x14\0\0\0\x03\0\0\0GNU\0" {
                return Err(format!("invalid ELF build ID for {label}").into());
            }
            hex(&note[16..])
        };
        Ok(Self {
            label,
            kind,
            path,
            short,
            shards,
            child,
            id,
        })
    }

    fn extract(&self, dir: &Path, objects: &mut Vec<PathBuf>) -> Result<Option<String>> {
        // LLVM does not consistently read rlib coverage maps directly.
        let entries = String::from_utf8(checked(llvm("llvm-ar").args(["t", self.path]))?)?;
        let before = objects.len();
        for member in entries.lines() {
            if matches!(member, "lib.rmeta" | "lib.rmeta-link") {
                continue;
            }
            if !relative(member) || member.contains('/') || !member.ends_with(".o") {
                return Err(format!("unexpected archive member {member}").into());
            }
            let output = dir.join(member);
            checked(
                llvm("llvm-ar")
                    .args(["p", self.path, member])
                    .stdout(File::create_new(&output)?),
            )?;
            objects.push(output);
        }
        if objects.len() == before {
            return Err(format!("no objects in {}", self.path).into());
        }
        self.declaration(&entries, &objects[before..])
    }

    fn declaration(&self, entries: &str, members: &[PathBuf]) -> Result<Option<String>> {
        let (package, _) = self
            .short
            .rsplit_once('/')
            .ok_or("missing library package")?;
        let source = format!("{package}/lib.rs");
        if !Path::new(&source).try_exists()? {
            return Ok(None);
        }
        let text = fs::read_to_string(&source)?;
        if !declaration_source(&text) {
            return Ok(None);
        }
        let [object] = members else {
            return Err(format!("unexpected declaration members for {source}").into());
        };
        let name = object
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("missing member name")?;
        if !entries.lines().eq(["lib.rmeta", "lib.rmeta-link", name]) {
            return Err(format!("incomplete declaration archive for {source}").into());
        }
        let metadata = checked(llvm("llvm-ar").args(["p", self.path, "lib.rmeta"]))?;
        let link = checked(llvm("llvm-ar").args(["p", self.path, "lib.rmeta-link"]))?;
        let digest = checked(Command::new("md5sum").args(["--", &source]))?;
        let md5 = str::from_utf8(&digest)?
            .strip_suffix(&format!("  {source}\n"))
            .ok_or("missing compiler file hash")?;
        if !metadata_agrees(&metadata, &link, &source, &text, name, md5) {
            return Err(format!("mismatched declaration metadata for {source}").into());
        }
        // LLVM must find no allocated bytes. Also check the complete ELF
        // section table at sealing and reporting time. Empty .text alone
        // does not rule out uninstantiated functions or coverage maps.
        if !checked(
            llvm("llvm-objcopy")
                .args(["-O", "binary"])
                .arg(object)
                .arg("-"),
        )?
        .is_empty()
        {
            return Err(format!("nonempty declaration object for {source}").into());
        }
        Ok(Some(source))
    }

    fn directory(&self, index: usize) -> PathBuf {
        let mut output = Path::new("bazel-testlogs").join(self.short);
        if self.shards > 1 {
            output.push(format!("shard_{}_of_{}", index + 1, self.shards));
        }
        output.join("test.outputs/llvm")
    }
}

struct Collection {
    run: String,
    dir: PathBuf,
    receipts: File,
    raw: Vec<Profile>,
}

impl Collection {
    fn new(dir: PathBuf) -> Result<Self> {
        let run = fs::read_to_string(dir.join("run.txt"))?
            .trim_end()
            .to_owned();
        if run.is_empty() || run.contains(char::is_whitespace) {
            return Err("expected a single invocation ID in run.txt".into());
        }
        let mut receipts = File::create_new(dir.join("receipts.tsv"))?;
        writeln!(
            receipts,
            "test\tshard\tpid\tbinary\tbuild_id\tbytes\thits\tsha256\tprofile"
        )?;
        Ok(Self {
            run,
            dir,
            receipts,
            raw: Vec::new(),
        })
    }

    fn collect(
        &mut self,
        target: &Target<'_>,
        index: usize,
        child: Option<&Target<'_>>,
    ) -> Result<()> {
        let action = Action {
            run: &self.run,
            target: target.label,
            index,
            shards: target.shards,
        };
        let dir = target.directory(index);
        let profiles = action.open(&dir)?;
        let names = std::iter::once(target.short).chain(child.map(|c| c.short));
        if fs::read(dir.join("programs.sha256"))? != sha256(Path::new("bazel-bin"), names)? {
            return Err("action executable digest changed".into());
        }
        self.profile(target, index, profiles.parent, target, &profiles.primary)?;
        match (child, profiles.children) {
            (Some(program), Some(children)) => {
                if children.program != format!("{}\n", program.short) {
                    return Err("subprocess does not match the declared binary".into());
                }
                for (pid, raw) in children.raw {
                    self.profile(target, index, pid, program, &raw)?;
                }
            }
            (None, None) => {}
            (None, Some(_)) | (Some(_), None) => {
                return Err("missing or unexpected subprocess launches".into());
            }
        }
        Ok(())
    }

    fn profile(
        &mut self,
        test: &Target<'_>,
        index: usize,
        pid: u32,
        program: &Target<'_>,
        raw: &Raw,
    ) -> Result<()> {
        let measured = raw.verify(&program.id)?;
        writeln!(
            self.receipts,
            "{}\t{index}\t{pid}\t{}\t{}\t{}\t{}\t{}\t{}",
            test.label,
            program.label,
            program.id,
            measured.size,
            measured.hits,
            raw.sha256,
            raw.path.display()
        )?;
        self.raw.push(Profile {
            path: raw.path.clone(),
            id: program.id.clone(),
            hits: measured.hits,
        });
        Ok(())
    }

    fn merge<'a>(dir: &Path, profiles: impl IntoIterator<Item = &'a Profile>) -> Result<PathBuf> {
        let output = dir.join("coverage.profdata");
        let list = dir.join("profiles.txt");
        let mut paths = File::create_new(&list)?;
        let mut expected = BTreeSet::new();
        let mut hits = 0_u128;
        for raw in profiles {
            writeln!(paths, "{}", raw.path.display())?;
            expected.insert(raw.id.as_str());
            hits = hits.checked_add(raw.hits).ok_or("counter sum overflow")?;
        }
        if expected.is_empty() || output.try_exists()? {
            return Err("no profiles to merge or coverage.profdata already exists".into());
        }
        checked(
            llvm("llvm-profdata")
                .args(["merge", "-failure-mode", "any", "-input-files"])
                .arg(&list)
                .arg("-o")
                .arg(&output),
        )?;
        let summary = String::from_utf8(checked(
            llvm("llvm-profdata")
                .args(["show", "--binary-ids"])
                .arg(&output),
        )?)?;
        let (_, ids) = summary
            .split_once("Binary IDs:")
            .ok_or("missing binary IDs in llvm-profdata output")?;
        let found = ids.split_whitespace().collect::<BTreeSet<_>>();
        let total = summary
            .lines()
            .find_map(|s| s.strip_prefix("Total count: "))
            .ok_or("missing LLVM counter sum")?
            .parse::<u128>()?;
        if total != hits {
            return Err("merged counter sum differs from raw profiles".into());
        }
        if found != expected {
            return Err("merged binary IDs differ from action inventory".into());
        }
        File::create_new(dir.join("merged.txt"))?.write_all(summary.as_bytes())?;
        Ok(output)
    }

    fn functions(&self, targets: &BTreeMap<&str, Target<'_>>) -> Result<()> {
        let mut images = BTreeMap::new();
        for target in targets.values() {
            if target.kind == "library" {
                continue;
            }
            if images
                .insert(target.id.as_str(), (target.path, Vec::new()))
                .is_some()
            {
                return Err("multiple executables share a build ID".into());
            }
        }
        for raw in &self.raw {
            let (_, profiles) = images
                .get_mut(raw.id.as_str())
                .ok_or("no executable matches the profile's build ID")?;
            profiles.push(raw);
        }
        let dir = self.dir.join("functions");
        fs::create_dir(&dir)?;
        let mut manifest = File::create_new(dir.join("objects.tsv"))?;
        writeln!(manifest, "partition\tbuild_id\tobject")?;
        let images = images.into_iter().collect::<Vec<_>>();
        for (index, group) in images.chunks(EXECUTABLES_PER_EXPORT).enumerate() {
            let part = dir.join(index.to_string());
            fs::create_dir(&part)?;
            let mut objects = Vec::new();
            let mut profiles = Vec::new();
            for (id, (object, raw)) in group {
                writeln!(manifest, "{index}\t{id}\t{object}")?;
                objects.push(PathBuf::from(object));
                profiles.extend_from_slice(raw);
            }
            let profile = if profiles.is_empty() {
                // Built but unused programs still contribute executable regions.
                File::create_new(part.join("profiles.txt"))?;
                None
            } else {
                Some(Self::merge(&part, profiles)?)
            };
            self.export(
                &objects,
                profile.as_deref(),
                &["export", "--format=text"],
                &format!("functions/{index}/coverage.json"),
            )?;
        }
        Ok(())
    }

    fn export(
        &self,
        objects: &[PathBuf],
        profile: Option<&Path>,
        args: &[&str],
        name: &str,
    ) -> Result<()> {
        let mut command = llvm("llvm-cov");
        command.args(args);
        if let Some(path) = profile {
            command
                .args(["--check-binary-ids", "--instr-profile"])
                .arg(path);
        } else {
            command.arg("--empty-profile");
        }
        let (first, rest) = objects.split_first().ok_or("no coverage objects")?;
        command.arg(first);
        for object in rest {
            command.arg("-object").arg(object);
        }
        checked(command.stdout(File::create_new(self.dir.join(name))?))?;
        Ok(())
    }
}

struct Profile {
    path: PathBuf,
    id: String,
    hits: u128,
}

fn main() -> Result<()> {
    let dir = PathBuf::from(env::args_os().nth(1).ok_or("usage: collect EVIDENCE_DIR")?);
    let mut collection = Collection::new(dir.clone())?;
    let labels = fs::read_to_string(dir.join("targets.txt"))?;
    let configured = fs::read_to_string(dir.join("objects.tsv"))?;
    let mut expected = labels.lines().collect::<BTreeSet<_>>();
    let mut targets = BTreeMap::new();
    // cquery can visit an identical configured artifact through several routes.
    for row in configured
        .lines()
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
    {
        let target = Target::parse(row)?;
        if !expected.remove(target.label) || targets.insert(target.short, target).is_some() {
            return Err(format!("unexpected or conflicting configured object: {row}").into());
        }
    }
    if !expected.is_empty() {
        return Err(format!("missing configured targets: {expected:?}").into());
    }

    let archive_dir = dir.join("archive");
    fs::create_dir(&archive_dir)?;
    let mut executables = Vec::new();
    let mut objects = Vec::new();
    let mut declarations = BTreeSet::new();
    let mut inventory = File::create_new(dir.join("members.tsv"))?;
    writeln!(inventory, "label\tbuild_id\tobject")?;
    for target in targets.values() {
        if target.kind == "library" {
            let start = objects.len();
            if let Some(source) = target.extract(&archive_dir, &mut objects)?
                && !declarations.insert(source)
            {
                return Err("ambiguous declaration package".into());
            }
            for object in &objects[start..] {
                writeln!(inventory, "{}\t-\t{}", target.label, object.display())?;
            }
        } else {
            executables.push(PathBuf::from(target.path));
            writeln!(
                inventory,
                "{}\t{}\t{}",
                target.label, target.id, target.path
            )?;
        }
        let child = if target.child == "-" {
            None
        } else {
            let program = targets
                .get(target.child)
                .ok_or("missing declared child in inventory")?;
            // Inventory keys are unique. An equal short path selects the
            // very same configured artifact, build ID and digest.
            let allowed = match program.kind {
                "host" | "interpreter" => true,
                "test" => {
                    target.short == program.short && profile_executable(target.label, target.short)
                }
                _ => false,
            };
            if !allowed {
                return Err("invalid program kind".into());
            }
            Some(program)
        };
        for index in 0..target.shards {
            collection
                .collect(target, index, child)
                .map_err(|e| format!("{} shard {index}: {e}", target.label))?;
        }
    }
    checked(
        Command::new("sha256sum")
            .arg("--")
            .args(targets.values().map(|t| t.path))
            .args(&objects)
            .stdout(File::create_new(dir.join("objects.sha256"))?),
    )?;
    let prof = Collection::merge(&dir, &collection.raw)?;
    // LLVM 22 otherwise coalesces distinct guards sharing a source location
    // even inside one function. Preserve every emitted pair in all controls.
    let lcov = ["export", "--format=lcov", "--unify-instantiations=false"];
    collection.export(&objects, None, &lcov, "archive.lcov")?;
    collection.export(&objects, None, &["export", "--format=text"], "archive.json")?;
    executables.extend(objects);
    collection.export(&executables, None, &lcov, "empty.lcov")?;
    collection.export(&executables, Some(&prof), &lcov, "coverage.lcov")?;
    collection.export(
        &executables,
        Some(&prof),
        &[
            "report",
            "--show-instantiation-summary",
            "--show-region-summary",
            "--show-branch-summary",
            "--use-color=false",
        ],
        "llvm-report.txt",
    )?;
    collection.functions(&targets)?;
    collection.export(
        &executables,
        Some(&prof),
        &["export", "--format=text", "--skip-functions"],
        "coverage.json",
    )?;
    if !declarations.is_empty() {
        let seal = declaration_seal(Path::new("."), &dir, &declarations)?;
        File::create_new(dir.join("declarations.sha256"))?.write_all(&seal)?;
    }
    println!("Collected {} profiles.", collection.raw.len());
    Ok(())
}

fn relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains([',', '\r', '\n', '\t'])
        && Path::new(path)
            .components()
            .all(|p| matches!(p, Component::Normal(_)))
}

fn llvm(name: &str) -> Command {
    let mut command = Command::new(Path::new(TOOLS).join(name));
    command.env_remove("DEBUGINFOD_URLS");
    command
}

// Some LLVM diagnostics signal dropped data even when the tool exits zero.
fn checked(command: &mut Command) -> Result<Vec<u8>> {
    let output = command.output()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(format!(
            "{} exited {}: {}",
            command.get_program().display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output.stdout)
}
