//! Check call admission boundaries from an external Rust client.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A caller cannot use job dispatch to enter an arbitrary guest activation.
#[test]
fn dispatch_requires_job_context() {
    check(
        include_str!("test_cases/dispatch_requires_job_context.pass.rs"),
        include_str!("test_cases/dispatch_requires_job_context.fail.rs"),
    );
}

/// A recorded realm and referrer do not prove that a call fits.
#[test]
fn metadata_cannot_admit_a_job() {
    check(
        include_str!("test_cases/metadata_cannot_admit_a_job.pass.rs"),
        include_str!("test_cases/metadata_cannot_admit_a_job.fail.rs"),
    );
}

/// Creating two job frames requires two admissions.
#[test]
fn admission_is_consumed() {
    check(
        include_str!("test_cases/admission_is_consumed.pass.rs"),
        include_str!("test_cases/admission_is_consumed.fail.rs"),
    );
}
