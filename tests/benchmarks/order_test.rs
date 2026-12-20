//! Exercise both script commands on an inventory whose alphabetical, pinned
//! and requested orders all differ.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use jillclimb_benchmark_corpus::{Corpus, Script};

const CASES: [&str; 6] = ["yellow", "absent", "blue", "red", "green", "orange"];
const SELECTION: &str = "green,red,yellow,orange,blue";
const INVENTORY: &str = "yellow,blue,red,green,orange";
const ORDERS: [(Option<&str>, &str); 6] = [
    (None, INVENTORY),
    (Some("INVENTORY"), INVENTORY),
    (Some("REVERSE"), "orange,green,red,blue,yellow"),
    (Some("SELECTION"), SELECTION),
    // Known orders from hashing the eight big-endian seed bytes followed by
    // the case name with SHA-256.
    (Some("SHUFFLE42"), "red,green,blue,yellow,orange"),
    (Some("MAX_SEED"), "yellow,red,orange,green,blue"),
];

fn corpus(dir: &str) -> PathBuf {
    let root = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(dir);
    let scripts = CASES.into_iter().map(|name| {
        (
            name,
            Script {
                source: include_str!("cases/fulfilled.js").into(),
                assets: vec![],
                note: String::new(),
            },
        )
    });
    Corpus::write(&root, "controls", SELECTION, scripts).unwrap();
    fs::remove_dir_all(root.join("absent")).unwrap();
    root
}

fn command(runner: &str, root: &Path, order: Option<&str>) -> Command {
    let mut cmd = Command::new(env::var_os(order.unwrap_or(runner)).unwrap());
    if order.is_some() {
        cmd.arg(env::var_os(runner).unwrap());
    }
    cmd.env("BENCH_MANIFEST", root.join("manifest.tsv"))
        .env("BENCH_CASE", SELECTION)
        .env_remove("JILLCLIMB_BENCH_PLAN")
        .env_remove("BENCH_DRY_RUN")
        .env_remove("TEST_SHARD_STATUS_FILE");
    if runner == "DIVAN_RUNNER" {
        cmd.env_remove("DIVAN_SORTR")
            .env_remove("DIVAN_SORT")
            .args(["--bench", "execute", "--color=never"]);
    }
    cmd
}

fn rejects(cmd: &mut Command, reason: &str) {
    let output = cmd.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains(reason),
        "{cmd:?} expected {reason:?}, got {output:?}"
    );
}

fn run_shard(cmd: &mut Command, index: usize, out: &Path) -> String {
    fs::create_dir(out).unwrap();
    let status = out.join("ack");
    let output = cmd
        .env("TEST_UNDECLARED_OUTPUTS_DIR", out)
        .env("TEST_TOTAL_SHARDS", "2")
        .env("TEST_SHARD_INDEX", index.to_string())
        .env("TEST_SHARD_STATUS_FILE", &status)
        .output()
        .unwrap();
    assert!(
        output.status.success() && status.is_file(),
        "{cmd:?} {output:?}"
    );
    String::from_utf8(output.stdout).unwrap()
}

fn on_shard<'a>(order: &'a str, members: &[&str]) -> Vec<&'a str> {
    order.split(',').filter(|s| members.contains(s)).collect()
}

/// A wildcard on a truncated inventory must never publish a success marker.
#[test]
fn empty_inventory() {
    let root = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join("empty");
    Corpus::write(&root, "controls", "*", std::iter::empty()).unwrap();
    let mut cmd = command("FIXED_RUNNER", &root, None);
    cmd.env("BENCH_CASE", "*")
        .env("TEST_UNDECLARED_OUTPUTS_DIR", &root)
        .arg("--nocapture");
    rejects(&mut cmd, "empty benchmark inventory");
    assert!(!root.join("selection.txt").exists());
}

/// Never silently sort a requested schedule by case name. The diagnostic
/// must tell the caller how to make Divan honor that schedule.
#[test]
fn conflicting_sort() {
    let mut cmd = command("DIVAN_RUNNER", &corpus("sort"), Some("INVENTORY"));
    rejects(cmd.env("DIVAN_SORT", "name"), "--sort=location");
}

/// Full-inventory ordinals determine fixed shard membership, including when
/// the filter leaves a gap. Each plan must match the actual passing samples.
#[test]
fn fixed() {
    let root = corpus("fixed");
    let shards = [&["yellow", "blue", "green"][..], &["red", "orange"]];
    for (order, sequence) in ORDERS {
        for (i, members) in shards.into_iter().enumerate() {
            let expected = on_shard(sequence, members);
            let out = root.join(format!("{order:?}-{i}"));
            run_shard(&mut command("FIXED_RUNNER", &root, order), i, &out);
            let mut plan = String::from("step\tcase\n");
            for (step, name) in expected.iter().enumerate() {
                writeln!(plan, "{}\t{name}", step + 1).unwrap();
            }
            assert_eq!(
                fs::read_to_string(out.join("plan.tsv")).unwrap(),
                plan,
                "{out:?}"
            );
            let metrics = fs::read_to_string(out.join("metrics.tsv")).unwrap();
            let passes: Vec<_> = metrics
                .lines()
                .filter_map(|row| {
                    let mut fields = row.strip_prefix("controls\t")?.split('\t');
                    let name = fields.next()?;
                    (fields.next()? == "PASS").then_some(name)
                })
                .collect();
            assert_eq!(passes, expected, "{out:?} {metrics}");
        }
    }
}

/// Divan assigns shards within the selected phase. Its terse listing takes
/// a different path from its measurement loop. Check the order of both.
#[test]
fn divan() {
    let root = corpus("divan");
    let shards = [&["yellow", "red", "orange"][..], &["blue", "green"]];
    for (order, sequence) in ORDERS {
        for (i, members) in shards.into_iter().enumerate() {
            let expected = on_shard(sequence, members);
            let mut cmd = command("DIVAN_RUNNER", &root, order);
            cmd.env("DIVAN_SORT", "location")
                .env("NEXTEST", "1")
                .args(["--list", "--format=terse"]);
            let listing = run_shard(&mut cmd, i, &root.join(format!("list-{order:?}-{i}")));
            let names: Vec<_> = listing
                .lines()
                .map(|row| {
                    let (phase, case) = row
                        .strip_suffix(": benchmark")
                        .unwrap()
                        .rsplit_once("::")
                        .unwrap();
                    assert!(phase.ends_with("::execute"), "{row}");
                    case
                })
                .collect();
            assert_eq!(names, expected, "{cmd:?}");

            let mut cmd = command("DIVAN_RUNNER", &root, order);
            if order.is_none() {
                cmd.arg("--sort=location");
            } else if order == Some("INVENTORY") {
                cmd.env("DIVAN_SORT", "name").arg("--sort=location");
            }
            cmd.arg("--sample-count=3");
            let table = run_shard(&mut cmd, i, &root.join(format!("measure-{order:?}-{i}")));
            let mut measured = Vec::new();
            for row in table.lines() {
                if let Some(name) = row.split_whitespace().find(|word| CASES.contains(word)) {
                    assert!(
                        row.rsplit('│').map(str::trim).take(2).eq(["3", "3"]),
                        "{row}"
                    );
                    measured.push(name);
                }
            }
            assert_eq!(measured, expected, "{cmd:?} {table}");
        }
    }
}
