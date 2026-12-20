//! Run the same checked iteration for fixed samples and Divan.
#![forbid(unsafe_code)]
#![cfg(test)]

fn main() {
    runner::run_suite();
}

/// Every selected workload must complete and pass its checks.
#[test]
fn wasm() {
    main();
}
