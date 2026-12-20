//! Feed ordered results from both fixed commands into the public report.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const NAMES: [&str; 6] = [
    "empty",
    "rows-100",
    "emit-only",
    "rows-1000",
    "status",
    "rows-0",
];
// The smoke plan interleaves modules and JSON. Shard membership still
// follows each case's original inventory ordinal.
const PLANS: [&str; 2] = [
    "step\tcase\n1\tempty\n2\trows-1000\n3\tstatus\n4\trows-0\n",
    "step\tcase\n1\trows-100\n2\temit-only\n",
];

struct Invocation {
    root: PathBuf,
    runner: &'static str,
    runs: usize,
}

impl Invocation {
    fn action(&self, run: usize, shard: usize) -> (PathBuf, Command) {
        let out = self.root.join(format!(
            "shard_{}_of_{}_run_{run}_of_{}/test.outputs",
            shard + 1,
            PLANS.len(),
            self.runs,
        ));
        let mut cmd = Command::new(env::var_os("SMOKE_PLAN").unwrap());
        cmd.arg(env::var_os(self.runner).unwrap());
        if self.runner == "CODE_MODE_RUNNER" {
            cmd.env_remove("V8_SCRIPT");
        }
        cmd.env_remove("BENCH_CASE")
            .env_remove("BENCH_DRY_RUN")
            .env("TEST_UNDECLARED_OUTPUTS_DIR", &out)
            .env("TEST_SHARD_STATUS_FILE", out.with_file_name("ack"))
            .env("TEST_SHARD_INDEX", shard.to_string())
            .env("TEST_TOTAL_SHARDS", PLANS.len().to_string());
        (out, cmd)
    }
}

fn run(cmd: &mut Command) {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{cmd:?} {output:?}");
}

/// Reported counts must match each engine's fresh-process repeats.
/// Replacing the last repeat with a dry run must invalidate the report.
#[test]
fn ordered_repeats() {
    let tmp = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap());
    let native = Invocation {
        root: tmp.join("native"),
        runner: "CODE_MODE_RUNNER",
        runs: 3,
    };
    let peer = Invocation {
        root: tmp.join("peer"),
        runner: "V8_RUNNER",
        runs: 2,
    };
    for suite in [&native, &peer] {
        for repeat in 1..=suite.runs {
            for (shard, plan) in PLANS.into_iter().enumerate() {
                let (out, mut cmd) = suite.action(repeat, shard);
                fs::create_dir_all(&out).unwrap();
                run(&mut cmd);
                assert_eq!(
                    fs::read_to_string(out.join("plan.tsv")).unwrap(),
                    plan,
                    "{cmd:?}"
                );
            }
        }
    }
    let report = || {
        let mut cmd = Command::new(env::var_os("REPORT").unwrap());
        cmd.arg(&native.root).arg("--v8").arg(&peer.root);
        cmd
    };
    let dest = tmp.join("report");
    run(report().arg("--out").arg(&dest));
    let medians = fs::read_to_string(dest.join("medians.tsv")).unwrap();
    let mut rows = medians.lines();
    let header = rows.next().unwrap();
    let index = |name| header.split('\t').position(|s| s == name).unwrap();
    let mut names = BTreeSet::from(NAMES);
    for row in rows {
        let fields: Vec<_> = row.split('\t').collect();
        let name = fields[index("case")];
        assert!(names.remove(name), "unexpected case {name}");
        assert_eq!(fields[index("repeats")], native.runs.to_string(), "{row}");
        assert_eq!(fields[index("v8_repeats")], peer.runs.to_string(), "{row}");
    }
    assert!(names.is_empty(), "missing medians {names:?}");

    let (out, mut dry) = native.action(native.runs, 0);
    fs::remove_dir_all(&out).unwrap();
    fs::create_dir(&out).unwrap();
    // Planning needs neither fixture bytes nor a worker.
    run(dry
        .env("BENCH_DRY_RUN", "1")
        .env("INPUTS", out.join("missing"))
        .env_remove("CODE_MODE_SAMPLE"));
    assert_eq!(fs::read_to_string(out.join("plan.tsv")).unwrap(), PLANS[0]);
    assert_eq!(
        fs::read_to_string(out.join("order.txt")).unwrap(),
        "selection"
    );
    for file in [
        "metrics.tsv",
        "limits.tsv",
        "callgrind.tsv",
        "profiles",
        "selection.txt",
    ] {
        assert!(!out.join(file).exists(), "dry run produced {file}");
    }
    let output = report().output().unwrap();
    assert!(
        !output.status.success() && output.stdout.is_empty(),
        "{output:?}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("selection marker"),
        "{output:?}"
    );
}
