//! Checks the realm version graph independently of the wire codec.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::mem::size_of;

use jillclimb_snapshot_schema::{
    MigrationError, MigrationIssue, Section, SnapshotAnchor, SnapshotOrigin, SnapshotVersion,
};

/// The authenticated writer index covers exactly the observed realm
/// schemas. Every origin visits each later schema in order.
#[test]
fn writer_history() {
    let first = [
        (250, 1),
        (314, 2),
        (451, 3),
        (543, 4),
        (796, 5),
        (800, 8),
        (1101, 9),
        (1306, 11),
    ];
    for writer in u16::MIN..=u16::MAX {
        let result = SnapshotOrigin::historical(writer);
        if !(250..=1325).contains(&writer) {
            assert_eq!(result, Err(MigrationError::UnknownWriter));
            continue;
        }
        let origin = result.unwrap();
        assert_eq!(origin.writer(), Some(writer));
        let start = first.iter().rposition(|(id, _)| *id <= writer).unwrap();
        let mut version = origin.version();
        for &(_, number) in &first[start..] {
            assert_eq!(version.number(), number);
            let next = version.next().unwrap();
            assert!(next > version);
            version = next;
        }
        assert_eq!(version, SnapshotVersion::V12);
        assert_eq!(version.number(), 12);
        version = version.next().unwrap();
        assert_eq!(version, SnapshotOrigin::CURRENT.version());
        assert_eq!(version.number(), 13);
        assert_eq!(version.next(), None);
    }
    assert_eq!(SnapshotOrigin::CURRENT.writer(), None);
}

/// A different real version, a never-written gap or an unknown future
/// version cannot select the record layout of an authenticated snapshot.
#[test]
fn headers_cannot_choose_the_origin() {
    for writer in [313, 450, 542, 795, 799, 1100, 1305, 1325] {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        for header in (0..=14).chain([u32::MAX]) {
            let expected = origin.version();
            if header == expected.number() {
                assert_eq!(origin.check_header(header), Ok(()));
            } else {
                let error = origin.check_header(header).unwrap_err();
                assert_eq!(error, MigrationError::HeaderMismatch { expected });
                assert_eq!(error.to_string(), format!("expected snapshot {expected:?}"));
            }
        }
    }
    assert_eq!(
        SnapshotOrigin::CURRENT.check_header(11),
        Err(MigrationError::HeaderMismatch {
            expected: SnapshotVersion::V13
        })
    );
    assert_eq!(
        SnapshotOrigin::CURRENT.check_header(12),
        Err(MigrationError::HeaderMismatch {
            expected: SnapshotVersion::V13,
        })
    );
    SnapshotOrigin::CURRENT.check_header(13).unwrap();
}

/// Errors carry only trusted schema information. Both types fit in one
/// machine word and can move with a suspended restore.
#[test]
fn local_failures_identify_the_step() {
    fn movable<T>()
    where
        T: Send + Sync,
    {
    }
    movable::<SnapshotOrigin>();
    movable::<MigrationError>();
    assert!(size_of::<SnapshotOrigin>() <= 4);
    assert!(size_of::<MigrationError>() <= 8);
    assert_eq!(
        MigrationError::UnknownWriter.to_string(),
        "unknown snapshot writer"
    );
    let error = MigrationError::Incompatible {
        section: Section::Jobs,
        from: SnapshotVersion::V5,
    };
    assert_eq!(error.to_string(), "cannot upgrade snapshot Jobs from V5");
    for (issue, message) in [
        (MigrationIssue::Schema, "an unsupported schema"),
        (MigrationIssue::DataVersion, "incompatible pinned data"),
        (
            MigrationIssue::LostInformation,
            "insufficient information for a lossless upgrade",
        ),
        (MigrationIssue::Malformed, "a malformed record"),
        (
            MigrationIssue::WriterMismatch,
            "a record inconsistent with the authorized writer",
        ),
    ] {
        let error = MigrationError::Record {
            section: Section::DateTimeFormat,
            at: 577,
            issue,
        };
        assert!(error.source().is_none());
        assert_eq!(
            error.to_string(),
            format!("snapshot DateTimeFormat at writer 577 has {message}")
        );
    }
}

/// A real historical writer cannot introduce a newer module record.
/// Each rejection identifies the writer and the section making the check.
#[test]
fn record_introduction_checks_the_authenticated_writer() {
    let old = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1418).unwrap();
    for section in [Section::Heap, Section::Jobs, Section::Suspensions] {
        assert_eq!(old.require_since(section, SnapshotVersion::V12), Ok(()));
        assert_eq!(
            old.require_since(section, SnapshotVersion::V13),
            Err(MigrationError::Record {
                section,
                at: 1418,
                issue: MigrationIssue::WriterMismatch,
            }),
        );
        assert_eq!(
            SnapshotOrigin::CURRENT.require_since(section, SnapshotVersion::V13),
            Ok(()),
        );
    }
}
