//! Check `RegExp` pattern edges, lookups and asynchronous work contracts.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Asking if a syntax node contains class strings used to return false.
#[test]
fn set_queries_require_set_ids() {
    check(
        include_str!("clients_cases/set_queries_require_set_ids.pass.rs"),
        include_str!("clients_cases/set_queries_require_set_ids.fail.rs"),
    );
}

/// A class string cannot serve as the target of a named backreference.
#[test]
fn references_require_capture_names() {
    check(
        include_str!("clients_cases/references_require_capture_names.pass.rs"),
        include_str!("clients_cases/references_require_capture_names.fail.rs"),
    );
}

/// Capture zero denotes the whole match and cannot be a backreference.
#[test]
fn references_require_capture_numbers() {
    check(
        include_str!("clients_cases/references_require_capture_numbers.pass.rs"),
        include_str!("clients_cases/references_require_capture_numbers.fail.rs"),
    );
}

/// A synchronous tick alone cannot satisfy the runtime parser's work contract.
#[test]
fn runtime_work_requires_an_explicit_step() {
    check(
        include_str!("clients_cases/runtime_work_requires_an_explicit_step.pass.rs"),
        include_str!("clients_cases/runtime_work_requires_an_explicit_step.fail.rs"),
    );
}

/// Runtime parsing cannot take a plain synchronous cancellation callback.
#[test]
fn runtime_parser_rejects_sync_work() {
    check(
        include_str!("clients_cases/runtime_parser_rejects_sync_work.pass.rs"),
        include_str!("clients_cases/runtime_parser_rejects_sync_work.fail.rs"),
    );
}

/// A retry cannot ask an arbitrary syntax node for its repetition bounds.
#[test]
fn retries_require_repetition_nodes() {
    check(
        include_str!("clients_cases/retries_require_repetition_nodes.pass.rs"),
        include_str!("clients_cases/retries_require_repetition_nodes.fail.rs"),
    );
}
