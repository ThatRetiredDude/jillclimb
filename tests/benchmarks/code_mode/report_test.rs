//! Run the report on complete and damaged invocations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use jillclimb_cases::Case;

const CASES: &str = "rows-0,status,read-large,scan-32,empty";
const METRICS: &str =
    "suite\tcase\tstatus\tsource_bytes\tcompile_ns\texecute_ns\tfuel\tlive_bytes\tdetail\n";
const LIMITS: &str =
    "case\tparse_work\tcompile_work\tverify_work\tfuel\tmemory_bytes\tframes\tmodules\tjobs\n";

struct Invocation(PathBuf);

impl Invocation {
    fn new(name: &str, shards: usize, runs: usize, selection: &str) -> Self {
        let root = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(name);
        for shard in 0..shards {
            for (run, (compile, execute)) in [("1", "1"), ("1", "100"), ("100", "1")]
                .into_iter()
                .take(runs)
                .enumerate()
            {
                let mut path = format!("run_{}_of_{runs}", run + 1);
                if shards > 1 {
                    path = format!("shard_{}_of_{shards}_{path}", shard + 1);
                }
                let path = root.join(path).join("test.outputs");
                fs::create_dir_all(&path).unwrap();
                fs::write(path.join("selection.txt"), selection).unwrap();
                let mut metrics = METRICS.to_owned();
                let mut limits = LIMITS.to_owned();
                for case in Case::all().skip(shard).step_by(shards) {
                    let name = case.name;
                    if selection != "*" && !selection.split(',').any(|s| s == name) {
                        writeln!(metrics, "code_mode\t{name}\tFILTERED\t\t\t\t\t\t").unwrap();
                        continue;
                    }
                    let compile = if case.is_json() { "" } else { compile };
                    writeln!(
                        metrics,
                        "code_mode\t{name}\tPASS\t{}\t{compile}\t{execute}\t12\t34\t{}",
                        case.source_bytes,
                        case.detail()
                    )
                    .unwrap();
                    writeln!(limits, "{name}{}", "\tunlimited".repeat(8)).unwrap();
                }
                fs::write(path.join("metrics.tsv"), metrics).unwrap();
                fs::write(path.join("limits.tsv"), limits).unwrap();
            }
        }
        Self(root)
    }

    fn report(&self) -> Command {
        let mut cmd = Command::new(env::var_os("REPORT").unwrap());
        cmd.env("BUILD_WORKING_DIRECTORY", &self.0).arg(".");
        cmd
    }
}

fn accepts(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn use_old_tag(path: &Path) {
    let saved = fs::read_to_string(path)
        .unwrap()
        .replace("code_mode\t", "runtime\t");
    fs::write(path, saved).unwrap();
}

fn rejects(cmd: &mut Command, reason: &str) {
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
    assert!(output.stdout.is_empty());
}

/// A success marker and header alone cannot supply a repeat.
#[test]
fn header_only_repeat() {
    let data = Invocation::new("header", 1, 3, "*");
    fs::write(data.0.join("run_2_of_3/test.outputs/metrics.tsv"), METRICS).unwrap();
    rejects(&mut data.report(), "incomplete inventory");
}

/// Empty selections on individual shards still require a marker. The cold
/// median pairs samples even when neither phase median comes from the same run.
#[test]
fn filtered_shard() {
    let data = Invocation::new("filtered", 2, 3, "status");
    let table = accepts(&mut data.report());
    let mut lines = table.lines();
    assert_eq!(lines.next(), Some("# medians"));
    assert!(
        lines
            .next()
            .unwrap()
            .ends_with("repeats\tcompile_ns\texecute_ns\tcold_ns\tfuel\tlive_bytes")
    );
    let row = lines.next().unwrap();
    assert!(
        row.starts_with("typical\tstatus\t") && row.ends_with("\t3\t1\t1\t101\t12\t34"),
        "{row}"
    );
    assert_eq!(lines.next(), None);
    let marker = data
        .0
        .join("shard_1_of_2_run_3_of_3/test.outputs/selection.txt");
    fs::remove_file(marker).unwrap();
    rejects(&mut data.report(), "selection marker");
}

/// An explicit layout ignores older layouts but cannot fill a gap from them.
#[test]
fn missing_action() {
    let data = Invocation::new("actions", 2, 3, CASES);
    fs::create_dir(data.0.join("test.outputs")).unwrap();
    rejects(&mut data.report(), "mixed invocations");
    let mut cmd = data.report();
    cmd.args(["--runs", "3", "--shards", "2"]);
    accepts(&mut cmd);
    fs::remove_dir_all(data.0.join("shard_1_of_2_run_2_of_3")).unwrap();
    rejects(&mut cmd, "missing shards or repeats");
}

/// Every measured case must have one passing row with the pinned identity,
/// positive times and interpreter counters.
#[test]
fn invalid_samples() {
    let data = Invocation::new("metrics", 1, 3, CASES);
    let path = data.0.join("run_1_of_3/test.outputs/metrics.tsv");
    let original = fs::read_to_string(&path).unwrap();
    for (from, to, reason) in [
        ("PASS", "FAIL", "failed or changed case"),
        ("PASS", "FILTERED", "failed or changed case"),
        ("sha256=", "sha256=0", "failed or changed case"),
        ("\t12\t34\t", "\t\t34\t", "invalid measurement"),
        ("\t1\t12\t", "\t0\t12\t", "zero measurement"),
        ("\t1\t12\t", "\tNaN\t12\t", "invalid measurement"),
    ] {
        fs::write(&path, original.replacen(from, to, 1)).unwrap();
        rejects(&mut data.report(), reason);
    }
    let duplicate = original.lines().nth(1).unwrap();
    fs::write(&path, format!("{original}{duplicate}\n")).unwrap();
    rejects(&mut data.report(), "duplicate case");
}

/// A score requires a complete, unlimited policy for each measured run.
#[test]
fn limits() {
    let data = Invocation::new("limits", 1, 3, CASES);
    let path = data.0.join("run_3_of_3/test.outputs/limits.tsv");
    let original = fs::read_to_string(&path).unwrap();
    for (invalid, reason) in [
        (
            original.replacen("unlimited", "100", 1),
            "unexpected guest quota",
        ),
        (LIMITS.to_owned(), "incomplete limits"),
        (original.replace("\tjobs", ""), "expected columns"),
        (original.replace("\tunlimited\n", "\n"), "expected 9 fields"),
    ] {
        fs::write(&path, invalid).unwrap();
        rejects(&mut data.report(), reason);
    }
}

/// Each case has equal weight regardless of repeat count. Controls never
/// contribute to scores or regressions. A fourfold gain and loss cancel.
#[test]
fn scores() {
    let data = Invocation::new("current", 1, 3, CASES);
    let peer = Invocation::new("previous", 1, 1, CASES);
    for run in 1..=3 {
        let path = data
            .0
            .join(format!("run_{run}_of_3/test.outputs/metrics.tsv"));
        let original = fs::read_to_string(&path).unwrap();
        fs::write(path, original.replace("\t1\t12\t", "\t4\t12\t")).unwrap();
    }
    let path = peer.0.join("run_1_of_1/test.outputs/metrics.tsv");
    let mut metrics = String::new();
    for row in fs::read_to_string(&path).unwrap().lines() {
        let mut fields: Vec<_> = row.split('\t').collect();
        fields[5] = match fields[1] {
            "status" => "16",
            "rows-0" => "4000000000000",
            "scan-32" => "100",
            "empty" => "4000",
            _ => fields[5],
        };
        writeln!(metrics, "{}", fields.join("\t")).unwrap();
    }
    fs::write(path, metrics).unwrap();
    let mut cmd = data.report();
    cmd.arg("--baseline")
        .arg(&peer.0)
        .args(["--out", "nested/report"]);
    let scores = accepts(&mut cmd);
    let out = data.0.join("nested/report");
    assert_eq!(scores, fs::read_to_string(out.join("scores.tsv")).unwrap());
    assert!(!scores.contains("control"));
    let execution: Vec<_> = scores
        .lines()
        .filter(|r| r.contains("\texecute_ns\t"))
        .collect();
    assert_eq!(
        execution,
        [
            "json\tbaseline\texecute_ns\t1\t1e+12\trows-0\t1e+12",
            "stress\tbaseline\texecute_ns\t1\t25\tscan-32\t25",
            "typical\tbaseline\texecute_ns\t2\t1\tread-large\t0.25",
        ]
    );
    let regressions = fs::read_to_string(out.join("regressions.tsv")).unwrap();
    assert!(regressions.contains("typical\texecute_ns\tread-large\t1\t4\t4\n"));
    assert!(!regressions.contains("control"));
    rejects(&mut cmd, "cannot create");
    let partial = Invocation::new("partial", 1, 1, "status");
    rejects(
        data.report().arg("--baseline").arg(partial.0),
        "mismatched selection",
    );
}

/// A baseline can predate the rename. All its repeats must use the same tag.
#[test]
fn saved_baseline() {
    let current = Invocation::new("renamed", 1, 1, "status");
    let saved = Invocation::new("saved", 1, 2, "status");
    let mut cmd = current.report();
    cmd.arg("--baseline").arg(&saved.0);
    let table = accepts(&mut cmd);
    use_old_tag(&saved.0.join("run_1_of_2/test.outputs/metrics.tsv"));
    rejects(&mut cmd, "expected suite");
    use_old_tag(&saved.0.join("run_2_of_2/test.outputs/metrics.tsv"));
    assert_eq!(accepts(&mut cmd), table);
}

/// An eager V8 peer has timings without guest counters. Stale measurements
/// from the lazy worker cannot establish a compile or execution ratio.
#[test]
fn v8_reference() {
    let data = Invocation::new("interpreter", 1, 3, CASES);
    let peer = Invocation::new("oracle", 1, 1, CASES);
    let out = peer.0.join("run_1_of_1/test.outputs");
    let path = out.join("metrics.tsv");
    let metrics = fs::read_to_string(&path)
        .unwrap()
        .replace("code_mode\t", "code_mode-v8-no-lazy\t");
    fs::write(&path, &metrics).unwrap();
    let mut cmd = data.report();
    cmd.arg("--v8").arg(&peer.0);
    rejects(&mut cmd, "unexpected oracle counters");
    let timings = metrics.replace("\t12\t34\t", "\t\t\t");
    fs::write(&path, &timings).unwrap();
    fs::write(out.join("limits.tsv"), LIMITS).unwrap();
    let table = accepts(&mut cmd);
    assert!(table.contains("v8_over_current_compile_ns"));
    assert!(!table.contains("v8_fuel"));
    assert!(
        table.contains("typical\tv8\tcold_ns\t2\t0.019801980198\tread-large\t0.019801980198\n")
    );
    fs::write(&path, timings.replacen("code_mode-v8", "runtime-v8", 1)).unwrap();
    rejects(&mut cmd, "expected suite");
    fs::write(&path, timings.replace("code_mode-v8", "runtime-v8")).unwrap();
    assert_eq!(accepts(&mut cmd), table);
    fs::write(path, timings.replace("-no-lazy", "")).unwrap();
    rejects(&mut cmd, "expected suite code_mode-v8-no-lazy");
}

/// A profile needs every phase and cannot be compared with wall time.
#[test]
fn profiles() {
    let selection = "rows-0,status";
    let data = Invocation::new("callgrind", 1, 1, selection);
    let out = data.0.join("run_1_of_1/test.outputs");
    let path = out.join("callgrind.tsv");
    let partial =
        "suite\tcase\tphase\tIr\ncode_mode\trows-0\texecute\t10\ncode_mode\tstatus\texecute\t42\n";
    fs::write(&path, partial).unwrap();
    rejects(&mut data.report(), "unexpected timing in profile");
    let metrics = out.join("metrics.tsv");
    let rows = fs::read_to_string(&metrics)
        .unwrap()
        .replace("\t1\t1\t12\t", "\t\t\t12\t")
        .replace("\t1\t12\t", "\t\t12\t");
    fs::write(&metrics, rows).unwrap();
    rejects(&mut data.report(), "missing compile profile");
    fs::write(&path, format!("{partial}code_mode\tstatus\tcompile\t8\n")).unwrap();
    let medians = accepts(&mut data.report());
    assert!(medians.contains("compile_Ir\texecute_Ir\tcold_Ir"));
    assert!(medians.ends_with("\t8\t42\t50\t12\t34\n"));
    // Bus events remain separate from instruction totals, including zero counts.
    fs::write(
        &path,
        concat!(
            "suite\tcase\tphase\tIr\tGe\n",
            "code_mode\trows-0\texecute\t10\t0\n",
            "code_mode\tstatus\texecute\t42\t7\n",
            "code_mode\tstatus\tcompile\t8\t1\n",
        ),
    )
    .unwrap();
    assert_eq!(accepts(&mut data.report()), medians);
    fs::write(&path, format!("{partial}code_mode\tstatus\tcompile\t8\n")).unwrap();
    use_old_tag(&path);
    rejects(&mut data.report(), "expected suite");
    use_old_tag(&metrics);
    assert_eq!(accepts(&mut data.report()), medians);
    let timed = Invocation::new("timed", 1, 1, selection);
    rejects(data.report().arg("--baseline").arg(timed.0), "event mode");
}
