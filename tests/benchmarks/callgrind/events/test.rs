//! Contracts for the Callgrind fields used to report benchmark counts.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io::ErrorKind;
use std::path::PathBuf;

use jillclimb_events::{Mode, Phase};

const PROFILE: &str = "\
part: 1
desc: Trigger: --dump-after=jillclimb_benchmarks::profile_compile
events: Ir
summary: 1024
fn=(1) compile
0 128
cfn=(2) verify
calls=1 0
0 896
fn=(2)
0 896
totals: 1024
";

/// Inclusive costs must not be added twice, and omitted trailing events are zero.
#[test]
fn phase_totals() {
    let path = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap()).join("totals");
    std::fs::write(&path, PROFILE).unwrap();
    assert_eq!(
        Mode::Instructions.read(Phase::Compile, &path).unwrap(),
        [1024]
    );
    let profile = PROFILE
        .replace("part: 1", "part: 2")
        .replace("profile_compile", "profile_execute")
        .replace(
            "events: Ir",
            "events: Ir Dr Dw I1mr D1mr D1mw ILmr DLmr DLmw Bc Bcm Bi Bim",
        )
        .replace("1024", "1024 99 0 2");
    std::fs::write(&path, profile).unwrap();
    assert_eq!(
        Mode::Simulate.read(Phase::Execute, &path).unwrap(),
        [1024, 99, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}

/// An elided zero bus count is valid only when Ge appears in the header.
#[test]
fn bus_events() {
    let path = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap()).join("bus");
    std::fs::write(&path, PROFILE).unwrap();
    assert_eq!(
        Mode::Bus.read(Phase::Compile, &path).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let profile = PROFILE.replace("events: Ir", "events: Ir Ge");
    std::fs::write(&path, &profile).unwrap();
    assert_eq!(Mode::Bus.read(Phase::Compile, &path).unwrap(), [1024, 0]);
    std::fs::write(&path, profile.replace("1024", "1024 37")).unwrap();
    assert_eq!(Mode::Bus.read(Phase::Compile, &path).unwrap(), [1024, 37]);
    assert_eq!(
        Mode::Instructions
            .read(Phase::Compile, &path)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

/// Missing collection, truncated dumps and mismatched profiles cannot look fast.
#[test]
fn reject_invalid_profiles() {
    let path = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap()).join("invalid");
    for (old, new) in [
        ("part: 1", "part: 2"),
        ("profile_compile", "profile_execute"),
        ("events: Ir", "events: Dr"),
        ("totals: 1024", ""),
        ("totals: 1024", "totals: 99"),
        ("totals: 1024", "totals: 1024\ntotals: 1024"),
        ("1024", "0"),
        ("1024", "100 1"),
        ("1024", "18446744073709551616"),
    ] {
        std::fs::write(&path, PROFILE.replace(old, new)).unwrap();
        assert!(
            Mode::Instructions.read(Phase::Compile, &path).is_err(),
            "{new}"
        );
    }
}
