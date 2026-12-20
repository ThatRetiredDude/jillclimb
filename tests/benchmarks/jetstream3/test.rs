#![forbid(unsafe_code)]
#![cfg(test)]

fn main() {
    runner::run_suite();
}

/// Every selected workload must complete and pass its checks.
#[test]
fn jetstream3() {
    main();
}
