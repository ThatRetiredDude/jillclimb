//! Check the public benchmark output on completed and interrupted scripts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::path::PathBuf;

use jillclimb_benchmark_inputs::{script, wasm};
use jillclimb_benchmarks::Suite;

/// A plain sample keeps its fixed clock and accepts deep calls, JSON and eval.
#[test]
fn unbounded_sample() {
    let source = include_str!("cases/depth.js");
    jillclimb_benchmarks::profile(source, &[]).unwrap();
}

/// A thrown, rejected, pending or wrong result must never look fast.
#[test]
fn only_successful_runs_have_execution_metrics() {
    let mut suite = Suite::new("controls", 12);
    let inline = |source| script(std::iter::empty::<&str>(), "", source);
    let ready = include_str!("cases/fulfilled.js");
    suite.run_script("ready", &inline(ready));
    for (name, source) in [
        ("syntax", include_str!("cases/incomplete_if.raw.js")),
        ("wrong", include_str!("cases/wrong.js")),
        ("unhandled", include_str!("cases/unhandled.js")),
        ("rejected", include_str!("cases/rejected.js")),
        ("pending", include_str!("cases/pending.js")),
    ] {
        suite.run_script(name, &inline(source));
    }
    suite.run_script("thrown", &inline(include_str!("cases/throw.js")));
    suite.run_script("repeated", &inline(ready));

    // A JS-only result or a module that was merely instantiated must never
    // produce Wasm metrics. Exercise the binary handoff and both profile dumps.
    let tmp = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap());
    let binary = jillclimb_wasm_host::wat(include_str!("cases/export.wat"));
    let module = tmp.join("answer.wasm");
    std::fs::write(&module, binary).unwrap();
    let files = &[("guest", module)];
    let instance = include_str!("cases/instance.js");
    let invoke = format!(include_str!("cases/invoke.js.in"), instance = instance);
    suite.run_script("answer", &wasm(&invoke, files, ""));
    suite.run_script(
        "no-module",
        &wasm(include_str!("cases/no_module.js"), files, ""),
    );
    suite.run_script(
        "no-call",
        &wasm(
            &format!(include_str!("cases/no_call.js.in"), instance = instance),
            files,
            "",
        ),
    );
    suite.run_script("answer-again", &wasm(&invoke, files, ""));

    let dir = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap());
    let profiling = std::env::var_os("JILLCLIMB_LOADER").is_some();
    let metrics = std::fs::read_to_string(dir.join("metrics.tsv")).unwrap();
    assert_eq!(metrics.lines().count(), 13);
    for row in metrics.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        if matches!(fields[1], "ready" | "repeated" | "answer" | "answer-again") {
            assert_eq!(fields[2], "PASS");
            if profiling {
                assert_eq!(fields[4..6], ["", ""]);
            }
            let first = if profiling { 6 } else { 4 };
            for number in &fields[first..8] {
                number.parse::<u128>().unwrap();
            }
        } else {
            assert_eq!(fields[2], "FAIL");
            assert_eq!(&fields[5..8], ["", "", ""]);
            assert!(!fields[8].is_empty());
        }
    }
    if profiling {
        // Intervening failed cases must neither publish profiles nor change
        // the machine instruction counts of the successful script.
        let table = std::fs::read_to_string(dir.join("callgrind.tsv")).unwrap();
        let mut rows = table.lines();
        let header = rows.next().unwrap();
        assert!(header.starts_with("suite\tcase\tphase\tIr"));
        let bus = std::env::var_os("JILLCLIMB_BUS").is_some();
        if bus {
            assert_eq!(header, "suite\tcase\tphase\tIr\tGe");
        }
        let mut counts = Vec::new();
        for case in ["ready", "repeated", "answer", "answer-again"] {
            for phase in ["compile", "execute"] {
                let row: Vec<_> = rows.next().unwrap().split('\t').collect();
                assert_eq!(row[..3], ["controls", case, phase]);
                let ir: u64 = row[3].parse().unwrap();
                assert!(ir > 0);
                // Repeated script and Wasm phases must preserve both counters.
                let ge = bus.then(|| row[4].parse::<u64>().unwrap());
                counts.push((ir, ge));
                assert!(dir.join(format!("profiles/{case}.{phase}.out")).is_file());
            }
        }
        assert_eq!(counts[..2], counts[2..4]);
        assert_eq!(counts[4..6], counts[6..]);
        assert!(rows.next().is_none());
        assert_eq!(dir.join("profiles").read_dir().unwrap().count(), 8);
    } else {
        assert!(!dir.join("callgrind.tsv").exists());
    }
    let limits = std::fs::read_to_string(dir.join("limits.tsv")).unwrap();
    let mut rows = limits.lines();
    let fields: Vec<_> = rows.next().unwrap().split('\t').collect();
    assert!(fields.contains(&"fuel") && fields.contains(&"memory_bytes"));
    for row in rows {
        let quotas: Vec<_> = row.split('\t').collect();
        assert_eq!(quotas.len(), fields.len());
        assert!(quotas[1..].iter().all(|&value| value == "unlimited"));
    }
    std::panic::catch_unwind(|| suite.finish()).unwrap_err();
}
