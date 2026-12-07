//! Checks the local scope and binding history for authenticated realm writers.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::num::NonZeroU8;

use jillclimb_environment_schema::Prefix;
use jillclimb_interpreter::{
    Fault, SnapshotError, SnapshotMigrationError, SnapshotMigrationIssue, SnapshotOrigin,
    SnapshotSection,
};

fn error(at: u16, issue: SnapshotMigrationIssue) -> SnapshotMigrationError {
    SnapshotMigrationError::Record {
        section: SnapshotSection::Environment,
        at,
        issue,
    }
}

/// Every origin reaches each subsequent layout. A later tag, including one
/// from a newer writer with the same realm header, must fail at its origin.
#[test]
fn writer_matrix() {
    for writer in 250..=1325 {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let (max, steps) = match writer {
            250..=298 => (4, 6),
            299..=494 => (5, 5),
            495..=758 => (8, 4),
            759..=982 => (9, 3),
            _ => (10, 2),
        };
        for tag in u8::MIN..=u8::MAX {
            let prefix = match NonZeroU8::new(tag) {
                Some(n) => Prefix::Tagged(n),
                None => Prefix::Lexical,
            };
            let mut count = 0;
            let result = prefix.upgrade(origin, || {
                count += 1;
                Ok(())
            });
            if tag <= max {
                let upgraded = result.unwrap();
                assert_eq!(upgraded, prefix);
                assert_eq!(upgraded.tag(), tag);
                assert_eq!(count, steps);
            } else {
                let issue = if matches!(tag, 1..=12 | 16 | 17) {
                    SnapshotMigrationIssue::WriterMismatch
                } else {
                    SnapshotMigrationIssue::Malformed
                };
                assert_eq!(result, Err(error(writer, issue)));
                assert_eq!(count, 0);
            }
        }
    }
}

/// A receiver without its callee or module identity cannot grant access
/// to a guessed function. A contemporary receiver still needs validation.
#[test]
fn unlinked_receiver() {
    for writer in [266, 315, 432, 455, 494, 495, 500, 791, 983, 1154, 1312] {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let at = if writer < 495 { 495 } else { writer };
        let result = Prefix::Receiver.upgrade(origin, || Ok(()));
        assert_eq!(
            result,
            Err(error(at, SnapshotMigrationIssue::LostInformation))
        );
    }
    let current = Prefix::Receiver
        .upgrade::<SnapshotMigrationError>(SnapshotOrigin::CURRENT, || {
            panic!("unexpected migration")
        })
        .unwrap();
    assert_eq!(current, Prefix::Receiver);
    assert_eq!(current.tag(), 0);
    assert!(size_of::<Prefix>() <= 2);
}

/// No record is returned after an interrupted edge, even when the next
/// step would reject the receiver for a different reason.
#[test]
fn interrupted_steps() {
    type Failure = SnapshotError<Infallible, Infallible>;
    let origin = SnapshotOrigin::historical(250).unwrap();
    for (prefix, steps) in [(Prefix::Lexical, 6), (Prefix::Receiver, 2)] {
        for interrupt in 1..=steps {
            let mut count = 0;
            let result = prefix.upgrade(origin, || {
                count += 1;
                if count == interrupt {
                    return Err(Failure::Fault(Fault::Cancelled));
                }
                Ok(())
            });
            assert_eq!(result, Err(Failure::Fault(Fault::Cancelled)));
            assert_eq!(count, interrupt);
        }
    }
}
