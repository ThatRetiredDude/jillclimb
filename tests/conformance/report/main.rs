//! Run the strict conformance suites and publish scores and case metadata as JSON.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use clap::{Arg, ArgAction};
use jillclimb_report::Run;
use serde_json::{Value, json};

const CATALOG: &str = include_str!("catalog.json");

// Build events include environment variables. Keep them private and publish
// only finished JSON, by atomic rename on the destination filesystem.
struct Staging(PathBuf);

impl Staging {
    fn new(destination: &Path, name: &str) -> Result<Self> {
        let parent = destination
            .parent()
            .context("output path has no parent directory")?;
        let path = parent.join(format!(".{name}-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .with_context(|| format!("cannot create staging directory {}", path.display()))?;
        Ok(Self(path))
    }

    fn save(&self, value: &Value, destination: &Path, mode: u32) -> Result<()> {
        let path = self.0.join("report");
        let file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)?;
        let mut out = BufWriter::new(file);
        serde_json::to_writer_pretty(&mut out, value)?;
        out.flush()?;
        fs::rename(path, destination)?;
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove {}: {error}", self.0.display());
        }
    }
}

fn main() -> Result<ExitCode> {
    let args = clap::Command::new("report")
        .about("Run the optimized strict conformance suites and write scores and case metadata as JSON")
        .arg(
            Arg::new("output")
                .long("output")
                .short('o')
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .default_value("conformance.json"),
        )
        .arg(
            Arg::new("commit")
                .long("commit")
                .value_name("SHA")
                .help("Identify the tested revision with its full Git commit hash"),
        )
        .arg(
            Arg::new("comparisons")
                .long("comparisons")
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .help(
                    "Replay misses in native shells and write separate private JSON (Linux x86-64)",
                ),
        )
        .arg(
            Arg::new("fresh")
                .long("fresh")
                .action(ArgAction::SetTrue)
                .help("Re-run all tests, ignoring cached Bazel test results"),
        )
        .get_matches();
    let cwd = env::var_os("BUILD_WORKING_DIRECTORY")
        .context("use bazel run //tests/conformance:report")?;
    let root = env::var_os("BUILD_WORKSPACE_DIRECTORY").context("missing Bazel workspace")?;
    let path = Path::new(&cwd).join(args.get_one::<PathBuf>("output").unwrap());
    let commit = args.get_one::<String>("commit").map(String::as_str);
    if let Some(sha) = commit {
        ensure!(
            sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "expected a 40-character lowercase commit hash"
        );
    }
    let comparisons = args
        .get_one::<PathBuf>("comparisons")
        .map(|p| Path::new(&cwd).join(p));
    if let Some(file) = &comparisons {
        ensure!(
            cfg!(all(target_os = "linux", target_arch = "x86_64")),
            "comparisons require Linux x86-64"
        );
        ensure!(file != &path, "use a separate file for comparisons");
    }
    let staging = Staging::new(&path, "conformance")?;
    let events = staging.0.join("events");
    let mut command = Command::new("bazel");
    command
        .current_dir(&root)
        .args([
            "test",
            "-c",
            "opt",
            "--config=strict",
            "--keep_going",
            "--nozip_undeclared_test_outputs",
            "--nobuild_event_json_file_path_conversion",
            "--build_event_json_file",
        ])
        .arg(&events);
    if args.get_flag("fresh") {
        // --nocache_test_results only reruns the grader. Give preparation
        // and every case action a new key too, even on consecutive fresh runs.
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        command
            .arg("--nocache_test_results")
            .arg(format!("--define=TEST262_RUN={now}-{}", std::process::id()));
    }
    let status = command
        .args([
            "//tests/conformance:all_suites",
            "//tests/conformance/additional:all_strict",
        ])
        .status()
        .context("cannot start bazel test; put mise's tools on PATH")?;
    // Bazel exits 3 for a completed build with failing tests.
    ensure!(
        matches!(status.code(), Some(0 | 3)),
        "incomplete conformance run ({status})"
    );
    let run = Run::read(BufReader::new(fs::File::open(&events)?), CATALOG)?;
    ensure!(
        run.passed() == status.success(),
        "report disagrees with the Bazel exit status"
    );
    ensure!(
        !args.get_flag("fresh") || run.cached() == 0,
        "--fresh reused cached shards"
    );
    if let Some(file) = comparisons {
        let private = Staging::new(&file, "comparisons")?;
        let observations = compare(&run, &private, Path::new(&root), args.get_flag("fresh"))?;
        private.save(&observations, &file, 0o600)?;
    }
    staging.save(&run.summary(commit), &path, 0o644)?;
    println!("Conformance report saved to {}", path.display());
    Ok(if run.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

fn compare(run: &Run, staging: &Staging, root: &Path, fresh: bool) -> Result<Value> {
    let cases = run.misses();
    if cases.is_empty() {
        return Ok(json!({}));
    }
    // Keep native shells inside a separate Bazel test, including when the
    // primary grades were cached. No guest source or observations cross over.
    let peers = staging.0.join("peers");
    let requests = staging.0.join("cases.json");
    fs::write(&requests, serde_json::to_vec(&cases)?)?;
    let mut replay = Command::new("bazel");
    replay
        .current_dir(root)
        .env("JILLCLIMB_MISSES", &requests)
        .args([
            "test",
            "-c",
            "opt",
            "--repo_env=JILLCLIMB_MISSES",
            "--test_arg=--exact",
            "--test_arg=replay",
            "--nozip_undeclared_test_outputs",
            "--nobuild_event_json_file_path_conversion",
            "--build_event_json_file",
        ])
        .arg(&peers);
    if fresh {
        replay.arg("--nocache_test_results");
    }
    let status = replay.arg("//tests/conformance/report:compare").status()?;
    ensure!(status.success(), "incomplete engine comparison ({status})");
    run.comparisons(BufReader::new(fs::File::open(peers)?))
}
