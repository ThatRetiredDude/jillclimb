//! Exercise the opt-in runner independently of fixed-count reports.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::path::PathBuf;
use std::process::Command;

use jillclimb::export_cache;
use jillclimb_workload::{Module, profile_compile, profile_execute};

const PHASES: [&str; 5] = [
    "parse_json",
    "parse_source",
    "compile_verify",
    "import_cache_verify",
    "execute",
];

fn runner(cases: &str) -> Command {
    let mut cmd = Command::new(env::var_os("DIVAN_RUNNER").unwrap());
    cmd.env("BENCH_CASE", cases).arg("--bench");
    cmd
}

fn smoke() -> Command {
    let mut cmd = Command::new(env::var_os("SMOKE_PLAN").unwrap());
    cmd.arg(env::var_os("DIVAN_RUNNER").unwrap())
        .arg("--bench")
        .env_remove("BENCH_CASE")
        .env_remove("DIVAN_SORT");
    cmd
}

/// Filters isolate one phase. A sample-size override cannot batch live realms.
#[test]
fn phases() {
    for phase in PHASES {
        let output = runner("rows-100,settled-2")
            .args([
                phase,
                "--sample-count=2",
                "--sample-size=64",
                "--color=never",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let table = String::from_utf8(output.stdout).unwrap();
        for name in PHASES {
            assert_eq!(table.contains(name), name == phase, "{table}");
        }
        let case = if phase == "parse_json" {
            "rows-100"
        } else {
            "settled-2"
        };
        let row = table.lines().find(|row| row.contains(case)).unwrap();
        let mut columns = row.rsplit('│').map(str::trim);
        assert_eq!(columns.next(), Some("2"), "wrong iteration count");
        assert_eq!(columns.next(), Some("2"), "wrong sample count");
    }
}

/// A direct invocation can still use native Divan sorting and replay it
/// from the log when no benchmark order is requested.
#[test]
fn native_sort() {
    let output = runner("rows-0,rows-100")
        .env_remove("JILLCLIMB_BENCH_PLAN")
        .env_remove("DIVAN_SORT")
        .args(["parse_json", "--sortr", "name", "--sample-count=1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let table = String::from_utf8(output.stdout).unwrap();
    assert!(
        table.find("rows-100").unwrap() < table.find("rows-0").unwrap(),
        "{table}"
    );
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("--sortr=name"), "{log}");
}

/// Each phase shards its own three cases in pinned order. Sharding JSON and
/// modules together would shift every module to the wrong shard.
#[test]
fn phase_local_order() {
    let tmp = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap());
    let output = smoke()
        .env("BENCH_DRY_RUN", "1")
        .env("TEST_SHARD_STATUS_FILE", tmp.join("ack"))
        .env("TEST_SHARD_INDEX", "0")
        .env("TEST_TOTAL_SHARDS", "2")
        .env("INPUTS", tmp.join("missing"))
        .env("NEXTEST", "1")
        .args(["--list", "--format=terse"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let listing = String::from_utf8(output.stdout).unwrap();
    for phase in PHASES {
        let expected = if phase == "parse_json" {
            ["rows-1000", "rows-0"]
        } else {
            ["emit-only", "status"]
        };
        let prefix = format!("::{phase}::");
        let names = listing
            .lines()
            .filter_map(|row| row.split_once(&prefix)?.1.strip_suffix(": benchmark"));
        assert!(names.eq(expected), "{phase} {listing}");
    }
}

/// Reject conflicting or partial selections, empty phases and damaged pins.
#[test]
fn incomplete() {
    let tmp = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap());
    std::fs::write(tmp.join("rows-100"), b"{}").unwrap();
    let mut conflict = smoke();
    conflict.env("BENCH_CASE", "status");
    for (mut cmd, reason) in [
        (conflict, "plan already selects cases"),
        (runner("rows-100,missing"), "unknown benchmark cases"),
        (runner("settled-2"), "no benchmark samples validated"),
        (runner("rows-100"), "wrong fixture digest"),
    ] {
        let output = cmd.env("INPUTS", &tmp).arg("parse_json").output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }
}

/// Equal source lengths cannot make distinct verified images interchangeable.
#[test]
fn image_mismatch() {
    let left = Module::new("1;\0\0").unwrap();
    let right = Module::new("2;\0\0").unwrap();
    let original = profile_compile(&left).unwrap();
    let changed = profile_compile(&right).unwrap();
    assert!(!left.source().identical(&changed, &original));
    assert!(left.source().import(&mut export_cache(&changed)).is_err());
}

/// The detached job compiles both strings during execution. Reusing its
/// outer program in a fresh realm must still emit the expected value.
#[test]
fn guest_compilation() {
    let inputs = PathBuf::from(env::var_os("INPUTS").unwrap());
    let fixture = std::fs::read_to_string(inputs.join("emit-only")).unwrap();
    let (_, fields) = fixture.split_once('\0').unwrap();
    let source = include_str!("worker_cases/guest-compilation.js");
    let input = format!("{source}\0{fields}");
    let module = Module::new(&input).unwrap();
    let code = profile_compile(&module).unwrap();
    for _ in 0..2 {
        let state = module.embedding.prepare().unwrap();
        let result = profile_execute(&state, &code).unwrap();
        state.check_module(&module, result).unwrap();
    }
}
