//! Score complete benchmark runs against a baseline or jitless V8.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::{Arg, ArgMatches, Command, value_parser};
use jillclimb_reporting::{Layout, Report};

const GUIDE: &str = "Compare completed Bazel benchmark invocations on the same machine.

Run both targets on an idle machine, for example

    bazel test --config=benchmark --runs_per_test=3 //tests/benchmarks/code_mode //tests/benchmarks/code_mode:v8

Select exact case IDs with --test_env=BENCH_CASE=rows-100,status.
Each family's pins.tsv lists its case IDs in the second column.
Use --test_sharding_strategy=forced=N for N shards. Save each target's
directory under bazel-testlogs/tests/benchmarks/code_mode before rerunning.
Keep the shard and run directory names. Use the same selection on each side.
If Bazel left directories from an earlier layout, specify --runs and --shards
to select a single layout explicitly. Never combine runs across invocations.

    bazel run //tests/benchmarks/code_mode:report -- current --baseline previous --v8 peer --out results

Each sample starts in a fresh process and JS realm. For module cases, both
engines install the mock before timing. Node initializes its module machinery
with an unrelated module. With --no-lazy, V8 compiles the mock during setup
and static functions with the timed module. Execution covers linking through
the last ready job, including lazy bindings, JSON copies, mock calls and any
compilation triggered by guest eval or Function. The mock uses no external
I/O or real delays.

JSON cases measure Realm::parse_json on bytes against UTF-8 decoding and
JSON.parse in jitless V8. There is no compile phase or base64 decoding.
All cases exclude fixture preparation, assertions and teardown. Cold cost
is the per-sample sum of both phases. Fuel excludes setup. Live bytes are
outstanding realm reservations at completion, including the installed adapter.
V8 has no comparable resource counters.

Each speed ratio divides the reference median by the current median. Above
one is faster. Each case has one vote within its group. Controls appear only
in the medians. Regressions list the largest cost increases against baseline.
Callgrind invocations report instruction counts (Ir) and ratios separately
from wall time. They cannot be compared to V8 or a different event mode.";

fn main() -> ExitCode {
    let path = |name, help| {
        Arg::new(name)
            .value_parser(value_parser!(PathBuf))
            .help(help)
    };
    let count = |name: &'static str, help| {
        Arg::new(name)
            .long(name)
            .value_parser(value_parser!(usize))
            .help(help)
    };
    let args = Command::new("report")
        .about(GUIDE)
        .infer_long_args(true)
        .args_override_self(true)
        .arg(path("current", "jillclimb target log directory").required(true))
        .arg(path("baseline", "Saved jillclimb target log directory").long("baseline"))
        .arg(path("v8", "Jitless V8 target log directory").long("v8"))
        .arg(path("out", "Write TSVs in a new directory").long("out"))
        .arg(count("runs", "Expected Bazel repeats on all sides"))
        .arg(count("shards", "Expected Bazel shards on all sides"))
        .get_matches();

    let current = args.get_one::<PathBuf>("current").expect("required path");
    if let Err(error) = report(&args, current) {
        eprintln!(
            "invalid benchmark results in {} ({error:#})",
            current.display()
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn report(args: &ArgMatches, current: &Path) -> Result<()> {
    let cwd =
        env::var_os("BUILD_WORKING_DIRECTORY").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let layout = match (args.get_one("shards"), args.get_one("runs")) {
        (None, None) => None,
        (shards, runs) => Some(Layout {
            shards: *shards.unwrap_or(&1),
            runs: *runs.unwrap_or(&1),
        }),
    };
    let path = |name| args.get_one::<PathBuf>(name).map(|p| cwd.join(p));
    let baseline = path("baseline");
    let v8 = path("v8");
    let report = Report::read(
        &cwd.join(current),
        baseline.as_deref(),
        v8.as_deref(),
        layout,
    )?;
    let mut stdout = io::stdout().lock();
    if let Some(dest) = path("out") {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(&dest).with_context(|| format!("cannot create {}", dest.display()))?;
        for (name, table) in report.tables() {
            let path = dest.join(format!("{name}.tsv"));
            fs::write(&path, table).with_context(|| format!("cannot write {}", path.display()))?;
        }
        if baseline.is_some() || v8.is_some() {
            stdout.write_all(report.scores().as_bytes())?;
        }
    } else {
        for (name, table) in report.tables() {
            if table.lines().nth(1).is_some() {
                write!(stdout, "# {name}\n{table}")?;
            }
        }
    }
    Ok(())
}
