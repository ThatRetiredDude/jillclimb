//! Check the public benchmark output on completed and interrupted scripts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::path::PathBuf;

use jillclimb_benchmarks::Suite;

/// A plain sample keeps its fixed clock and accepts deep calls, JSON and eval.
#[test]
fn unbounded_sample() {
    let source = r#"
        function depth(n) { return n === 0 ? 0 : 1 + depth(n - 1); }
        const calls = 1025, containers = 1025, grammar = 8193;
        const nested = "[".repeat(containers) + "0" + "]".repeat(containers);
        Date.now() === Date.UTC(2020, 0, 1) && typeof WebAssembly === "undefined" &&
            depth(calls) === calls && Array.isArray(JSON.parse(nested)) &&
            eval("(".repeat(grammar) + "1" + ")".repeat(grammar)) === 1
    "#;
    jillclimb_benchmarks::profile(source, &[]).unwrap();
}

/// A thrown, rejected, pending or wrong result must never look fast.
#[test]
fn only_successful_runs_have_execution_metrics() {
    let mut suite = Suite::new("controls", 12);
    let ready = "Promise.resolve().then(() => true)";
    suite.run("ready", &[], "", ready);
    for (name, source) in [
        ("syntax", "if ("),
        ("wrong", "false"),
        ("unhandled", "Promise.reject(1); true"),
        ("rejected", "Promise.reject(1)"),
        ("pending", "new Promise(() => {})"),
    ] {
        suite.run(name, &[], "", source);
    }
    suite.run("thrown", &[], "", "throw 1");
    suite.run("repeated", &[], "", ready);

    // A JS-only result or a module that was merely instantiated must never
    // produce Wasm metrics. Exercise the binary handoff and both profile dumps.
    let tmp = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap());
    let binary =
        jillclimb_wasm_host::wat(r#"(module (func (export "answer") (result i32) i32.const 42))"#);
    std::fs::write(tmp.join("answer.wasm"), binary).unwrap();
    let manifest = tmp.join("control.tsv");
    std::fs::write(&manifest, "answer.wasm\ttest\n").unwrap();
    suite.add_manifest(manifest);
    let files = &[("guest", "answer.wasm")];
    let instance =
        "const guest = new WebAssembly.Instance(new WebAssembly.Module(benchmarkBytes('guest')));";
    let wasm = format!("{instance} guest.exports.answer() === 42");
    suite.run_wasm("answer", &wasm, files, "");
    suite.run_wasm("no-module", "true", files, "");
    suite.run_wasm("no-call", &format!("{instance} true"), files, "");
    suite.run_wasm("answer-again", &wasm, files, "");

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
        assert!(rows.next().unwrap().starts_with("suite\tcase\tphase\tIr"));
        let mut counts = Vec::new();
        for case in ["ready", "repeated", "answer", "answer-again"] {
            for phase in ["compile", "execute"] {
                let row: Vec<_> = rows.next().unwrap().split('\t').collect();
                assert_eq!(row[..3], ["controls", case, phase]);
                let ir: u64 = row[3].parse().unwrap();
                assert!(ir > 0);
                counts.push(ir);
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
