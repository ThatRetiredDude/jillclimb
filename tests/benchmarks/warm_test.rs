//! Exercise the actual Divan entry point with a Wasm call small enough to
//! make phase filtering, job drain and per-sample checks cheap to test.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use jillclimb_benchmark_corpus::Corpus;
use jillclimb_benchmark_inputs::wasm;

const PHASES: [&str; 4] = [
    "parse_source",
    "compile_verify",
    "import_cache_verify",
    "execute",
];

/// All four phases must honor the filter and validate both iterations.
/// Missing bytes for an unselected case must never be loaded.
#[test]
fn selected() {
    let root = controls("selected");
    fs::remove_dir_all(root.join("no-call")).unwrap();
    for phase in PHASES {
        let output = runner(&root).arg(phase).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let table = String::from_utf8(output.stdout).unwrap();
        for name in PHASES {
            assert_eq!(table.contains(name), name == phase, "{table}");
        }
        let row = table
            .lines()
            .find(|row| row.contains("answer"))
            .expect("missing case");
        assert!(
            row.rsplit('│').map(str::trim).take(2).eq(["2", "2"]),
            "{row}"
        );
    }
}

/// An instantiated module and a true JS result are insufficient. Reference
/// runs for compile/import and every execution sample must observe a Wasm call.
#[test]
fn no_call() {
    let root = controls("missing");
    for phase in &PHASES[1..] {
        let output = runner(&root)
            .env("BENCH_CASE", "no-call")
            .arg(phase)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("no Wasm execution"),
            "{output:?}"
        );
    }
}

fn controls(dir: &str) -> PathBuf {
    let root = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(dir);
    fs::create_dir(&root).unwrap();
    let module = root.join("guest.wasm");
    fs::write(
        &module,
        jillclimb_wasm_host::wat(include_str!("cases/export.wat")),
    )
    .unwrap();
    let instance = include_str!("cases/instance.js");
    let cases = [
        (
            "answer",
            format!(include_str!("warm_cases/fresh.js.in"), instance = instance),
        ),
        (
            "no-call",
            format!(include_str!("cases/no_call.js.in"), instance = instance),
        ),
    ];
    let scripts = cases
        .into_iter()
        .map(|(name, source)| (name, wasm(&source, &[("guest", &module)], "")));
    Corpus::write(&root, "controls", "answer", scripts).unwrap();
    root
}

fn runner(root: &Path) -> Command {
    let mut cmd = Command::new(env::var_os("DIVAN_RUNNER").unwrap());
    cmd.env("BENCH_MANIFEST", root.join("manifest.tsv"))
        .env_remove("BENCH_CASE")
        .args(["--bench", "--sample-count=2", "--color=never"]);
    cmd
}
