//! Run the strict conformance suites and publish their standalone HTML report.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, ensure};
use clap::{Arg, ArgAction};
use jillclimb_report::Run;

const CATALOG: &str = include_str!("catalog.json");

// Build events include environment variables. Keep them private and publish
// only the finished HTML, by atomic rename on the destination filesystem.
struct Staging(PathBuf);

impl Staging {
    fn new(parent: &Path) -> Result<Self> {
        let path = parent.join(format!(".conformance-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .with_context(|| format!("cannot create staging directory {}", path.display()))?;
        Ok(Self(path))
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
        .about("Run the optimized strict conformance suites and write a standalone HTML table")
        .arg(
            Arg::new("output")
                .long("output")
                .short('o')
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .default_value("conformance.html"),
        )
        .arg(
            Arg::new("no-comparisons")
                .long("no-comparisons")
                .action(ArgAction::SetTrue)
                .help("Skip native JavaScript shell replays of missed cases"),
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
    let staging = Staging::new(
        path.parent()
            .context("output path has no parent directory")?,
    )?;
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
        command.arg("--nocache_test_results");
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
    let mut run = Run::read(BufReader::new(fs::File::open(&events)?), CATALOG)?;
    ensure!(
        run.passed() == status.success(),
        "report disagrees with the Bazel exit status"
    );
    ensure!(
        !args.get_flag("fresh") || run.cached() == 0,
        "--fresh reused cached shards"
    );
    let cases = run.misses();
    if !cases.is_empty()
        && !args.get_flag("no-comparisons")
        && cfg!(all(target_os = "linux", target_arch = "x86_64"))
    {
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
        if args.get_flag("fresh") {
            replay.arg("--nocache_test_results");
        }
        let status = replay.arg("//tests/conformance/report:compare").status()?;
        ensure!(status.success(), "incomplete engine comparison ({status})");
        run.attach_comparisons(BufReader::new(fs::File::open(peers)?))?;
    }
    let page = staging.0.join("report");
    let mut out = BufWriter::new(fs::File::create(&page)?);
    run.write_html(&mut out)?;
    out.flush()?;
    fs::rename(page, &path)?;
    println!("Conformance report saved to {}", path.display());
    Ok(if run.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}
