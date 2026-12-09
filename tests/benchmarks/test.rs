//! Check the public benchmark output on completed and interrupted scripts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::path::PathBuf;

use jillclimb_benchmarks::Suite;

/// A thrown, rejected, pending or wrong result must never look fast.
#[test]
fn only_successful_runs_have_execution_metrics() {
    let mut suite = Suite::new("controls", 7);
    suite.run("ready", &[], "", "Promise.resolve().then(() => true)");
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

    let dir = PathBuf::from(std::env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap());
    let metrics = std::fs::read_to_string(dir.join("metrics.tsv")).unwrap();
    assert_eq!(metrics.lines().count(), 8);
    for row in metrics.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        if fields[1] == "ready" {
            assert_eq!(fields[2], "PASS");
            for number in &fields[4..8] {
                number.parse::<u128>().unwrap();
            }
        } else {
            assert_eq!(fields[2], "FAIL");
            assert_eq!(&fields[5..8], ["", "", ""]);
            assert!(!fields[8].is_empty());
        }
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
