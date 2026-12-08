#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;

use jillclimb_code_history::{
    BYTECODE_VERSION, CodeMigrationError, CodeRecord, ImageEpoch, Step, Upgrade,
};
use jillclimb_snapshot::{MigrationError, SnapshotAnchor, SnapshotOrigin};

/// Every actual writer has exactly one forward path ending at the
/// current version. Cache writers appeared after packed retained code.
#[test]
fn writer_paths() {
    for version in 2..=BYTECODE_VERSION {
        if version == 14 {
            assert_eq!(
                Upgrade::image(version),
                Err(CodeMigrationError::MissingStep)
            );
            assert_eq!(
                Upgrade::cache(version),
                Err(CodeMigrationError::MissingStep)
            );
            continue;
        }
        let path = Upgrade::image(version).unwrap();
        let mut next = version;
        for step in path.steps() {
            assert_eq!(step.from(), next);
            assert_eq!(step.to(), if next == 13 { 15 } else { next + 1 });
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
    assert_eq!(size_of::<Option<ImageEpoch>>(), 1);
    let first = [
        314, 456, 457, 620, 621, 687, 880, 983, 1125, 1142, 1204, 1205,
    ];
    for writer in 314..=1325 {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let issued = u32::try_from(first.partition_point(|&index| index <= writer)).unwrap() + 1;
        for version in 2..=BYTECODE_VERSION {
            let result = ImageEpoch::retained(version, origin.key());
            if version == issued {
                result.unwrap();
            } else {
                assert_eq!(result, Err(CodeMigrationError::WriterMismatch));
            }
        }
    }
    for writer in [0, 249, 1326, u16::MAX] {
        assert_eq!(
            SnapshotOrigin::historical(writer),
            Err(MigrationError::UnknownWriter)
        );
    }
    for writer in 250..=313 {
        assert_eq!(
            ImageEpoch::retained(2, SnapshotOrigin::historical(writer).unwrap().key()),
            Err(CodeMigrationError::UnknownWriter)
        );
    }
    let current = ImageEpoch::retained(BYTECODE_VERSION, SnapshotOrigin::CURRENT.key()).unwrap();
    assert!(
        Upgrade::image(2)
            .unwrap()
            .uncertain_declarations(Some(current))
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
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let epoch = ImageEpoch::retained(2, origin.key()).unwrap();
        assert_eq!(path.uncertain_declarations(Some(epoch)), writer < 362);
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

/// A local ordinal and realm version can agree on two histories. The
/// retained code reader must require its own evidence for each writer.
#[test]
fn retained_code_keeps_the_history_anchor() {
    let mut collisions = 0;
    for (anchor, first, last) in [
        (SnapshotAnchor::Stack, 743, 746),
        (SnapshotAnchor::Realms, 1316, 1465),
        (SnapshotAnchor::Threaded, 1326, 1377),
        (SnapshotAnchor::Integrated, 1326, 1463),
    ] {
        // A schema range extension must also extend the code admission tests.
        for writer in [first - 1, last + 1] {
            assert_eq!(
                SnapshotOrigin::at(anchor, writer),
                Err(MigrationError::UnknownWriter),
                "{anchor:?} writer {writer}"
            );
        }
        let unsupported = CodeMigrationError::UnsupportedHistory(anchor);
        assert!(unsupported.source().is_none());
        assert_eq!(
            unsupported.to_string(),
            format!("unsupported retained bytecode history {anchor:?}")
        );
        for writer in first..=last {
            let origin = SnapshotOrigin::at(anchor, writer).unwrap();
            if writer <= 1325 {
                let original = SnapshotOrigin::historical(writer).unwrap();
                assert_eq!(original.writer(), origin.writer());
                assert_eq!(original.version(), origin.version());
                assert_ne!(original.key(), origin.key());
                let issued = if writer < 880 { 7 } else { 13 };
                ImageEpoch::retained(issued, original.key()).unwrap();
                collisions += 1;
            }
            for version in 2..=BYTECODE_VERSION {
                assert_eq!(
                    ImageEpoch::retained(version, origin.key()),
                    Err(unsupported),
                    "{anchor:?} writer {writer} with bytecode {version}"
                );
            }
        }
    }
    assert_eq!(collisions, 14);
}

/// The first module-job snapshot retains v15 code. Its required version
/// remains fixed even when a newer writer changes the current format.
#[test]
fn first_module_snapshot_binds_its_retained_version() {
    let origin = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1605).unwrap();
    assert_eq!(origin.version().number(), 13);
    let epoch = ImageEpoch::retained(15, origin.key()).unwrap();
    let upgrade = Upgrade::image(15).unwrap();
    assert!(!upgrade.uncertain_declarations(Some(epoch)));
    assert_eq!(epoch.admit(CodeRecord::Goal, 1), Ok(()));
    assert_eq!(epoch.admit(CodeRecord::Instruction, 71), Ok(())); // import.meta
    assert_eq!(epoch.admit(CodeRecord::Instruction, 85), Ok(())); // import()

    for version in (0..=16).chain([u32::MAX]) {
        if version != 15 {
            assert_eq!(
                ImageEpoch::retained(version, origin.key()),
                Err(CodeMigrationError::WriterMismatch)
            );
        }
    }
}
