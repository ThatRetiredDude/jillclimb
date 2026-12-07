#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;

use jillclimb_code_history::{
    BYTECODE_VERSION, CodeMigrationError, CodeRecord, ImageEpoch, Step, Upgrade,
};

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

/// Every authenticated writer binds exactly one packed version. The
/// earliest standalone writer could not retain code in a realm.
#[test]
fn paired_versions() {
    let first = [
        314, 456, 457, 620, 621, 687, 880, 983, 1125, 1142, 1204, 1205,
    ];
    for writer in 314..=1325 {
        let issued = u32::try_from(first.partition_point(|&index| index <= writer)).unwrap() + 1;
        for version in 2..=BYTECODE_VERSION {
            let result = ImageEpoch::retained(version, Some(writer));
            if version == issued {
                result.unwrap();
            } else {
                assert_eq!(result, Err(CodeMigrationError::WriterMismatch));
            }
        }
    }
    for writer in [0, 250, 313, 1326, u16::MAX] {
        assert_eq!(
            ImageEpoch::retained(2, Some(writer)),
            Err(CodeMigrationError::UnknownWriter)
        );
    }
    assert_eq!(
        ImageEpoch::retained(BYTECODE_VERSION, None),
        Ok(ImageEpoch::Complete)
    );
    assert_eq!(
        ImageEpoch::retained(2, None),
        Err(CodeMigrationError::WriterMismatch)
    );
}

/// Sharing a schema number cannot roll later instructions, function
/// kinds or the inherited eval goal back into an earlier writer.
#[test]
fn early_images() {
    let path = Upgrade::image(2).unwrap();
    assert!(path.uncertain_declarations(None));
    assert!(!Upgrade::image(3).unwrap().uncertain_declarations(None));
    for writer in 314..=455 {
        let epoch = ImageEpoch::retained(2, Some(writer)).unwrap();
        assert_eq!(path.uncertain_declarations(Some(writer)), writer < 362);
        for (kind, tag, first) in [
            (CodeRecord::Instruction, 49, 314),
            (CodeRecord::Instruction, 50, 366),
            (CodeRecord::Instruction, 55, 366),
            (CodeRecord::Instruction, 59, 367),
            (CodeRecord::Instruction, 61, 367),
            (CodeRecord::Function, 10, 314),
            (CodeRecord::Function, 11, 367),
            (CodeRecord::Goal, 1, 314),
            (CodeRecord::Goal, 2, 370),
        ] {
            let expected = if writer >= first {
                Ok(())
            } else {
                Err(Step::References.incompatible(kind))
            };
            assert_eq!(epoch.admit(kind, tag), expected);
        }
    }
}
