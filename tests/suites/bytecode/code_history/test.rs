#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;

use jillclimb_code_history::{BYTECODE_VERSION, CodeMigrationError, CodeRecord, Step, Upgrade};

/// Every actual writer has exactly one forward path ending at the
/// current version. Cache writers appeared after packed retained code.
#[test]
fn writer_paths() {
    for version in 2..=BYTECODE_VERSION {
        let path = Upgrade::image(version).unwrap();
        let mut next = version;
        for step in path.steps() {
            assert_eq!(step.from(), next);
            assert_eq!(step.to(), next + 1);
            next = step.to();
        }
        assert_eq!(next, BYTECODE_VERSION);
        if version < 4 {
            assert_eq!(
                Upgrade::cache(version),
                Err(CodeMigrationError::UnknownVersion)
            );
        } else {
            assert_eq!(Upgrade::cache(version).unwrap(), path);
        }
    }
    for version in [0, 1, BYTECODE_VERSION + 1, u32::MAX] {
        let reason = if version < 2 {
            CodeMigrationError::UnknownVersion
        } else {
            CodeMigrationError::FutureVersion
        };
        assert_eq!(Upgrade::image(version).unwrap_err(), reason);
        assert_eq!(Upgrade::cache(version).unwrap_err(), reason);
    }
}

/// Small typed causes carry the exact schema edge and record domain
/// without copying any untrusted payload into error messages.
#[test]
fn causes_identify_the_step() {
    assert!(size_of::<CodeMigrationError>() <= 4);
    let malformed = Step::PrivateNames.malformed(CodeRecord::Constant);
    let incompatible = Step::DynamicImports.incompatible(CodeRecord::Instruction);
    assert_eq!(
        malformed.to_string(),
        "malformed Constant during bytecode upgrade 4 to 5"
    );
    assert_eq!(
        incompatible.to_string(),
        "incompatible Instruction during bytecode upgrade 11 to 12"
    );
    assert!(malformed.source().is_none());
    assert!(incompatible.source().is_none());
}
