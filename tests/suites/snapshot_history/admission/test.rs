//! Hand-authored controls for idle realm framing and authorization.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, Checkpoint, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit,
    Policy, Realm, Resource, SnapshotAnchor, SnapshotError, SnapshotMigrationError, SnapshotOrigin,
    SnapshotReader, SnapshotSection, SnapshotVersion, SnapshotWriter, Value, WriterLayout, compile,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const V1: [Atom; 4] = [Atom::U32(1), Atom::U8(0), Atom::U32(0), Atom::U32(0)];

struct Services(AtomicBool);

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl ExtensionHost for Services {}
jillclimb_host::implement_storage!(Services);

struct CancelAtEnd<'a>(&'a Services, Input<'a>);

impl SnapshotReader for CancelAtEnd<'_> {
    type Error = std::io::Error;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let field = self.1.read()?;
        if field.is_none() {
            self.0.0.store(true, Ordering::Relaxed);
        }
        Ok(field)
    }
}

fn first_writer(saved: &Budget) -> Checkpoint {
    Checkpoint::from_historical_parts(
        &Local,
        saved,
        13,
        SnapshotOrigin::historical(266).unwrap(),
        WriterLayout::empty(),
    )
    .unwrap()
}

fn stream(encoding: Encoding, fields: &[Atom]) -> Output {
    let mut output = Output::new(encoding);
    for &field in fields {
        output.write(field).unwrap();
    }
    output
}

/// An absent store must account for zero live entries. A historical stream
/// cannot request secondary realm authority or bypass exact framing.
#[test]
fn reject_incompatible_sections() {
    let policy = Policy::permissive();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let output = stream(encoding, &V1);
        for (resource, section) in [
            (Resource::Frames, SnapshotSection::Suspensions),
            (Resource::Modules, SnapshotSection::Programs),
        ] {
            let mut saved = Budget::new(&policy);
            saved.charge(&Local, resource, 1).unwrap();
            let checkpoint = first_writer(&saved);
            let result = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ));
            let Err(SnapshotError::Migration(error)) = result else {
                panic!("expected typed migration failure");
            };
            assert_eq!(
                error,
                SnapshotMigrationError::Incompatible {
                    section,
                    from: checkpoint.origin().version(),
                }
            );
        }
        let checkpoint = first_writer(&Budget::new(&policy));
        let mut bad = V1;
        bad[0] = Atom::U32(SnapshotOrigin::CURRENT.version().number());
        bad[1] = Atom::U8(1);
        let mut forged = stream(encoding, &bad);
        let mut input = forged.input();
        let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut input));
        assert!(matches!(
            result,
            Err(SnapshotError::Migration(
                SnapshotMigrationError::HeaderMismatch { .. }
            ))
        ));
        assert_eq!(input.read().unwrap(), Some(Atom::U8(1)));
        forged = stream(encoding, &V1);
        forged.write(Atom::U8(1)).unwrap();
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut forged.input()
            )),
            Err(SnapshotError::Trailing)
        ));
    }
}

/// Cancellation at EOF prevents publication. Retrying and advancing to the
/// current writer preserves spent fuel and the stricter authorized policy.
#[test]
fn cancel_then_upgrade() {
    let program = run(compile(
        &Local,
        "2+5",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut saved = Budget::new(&policy);
        saved.charge(&Local, Resource::Fuel, 9).unwrap();
        let checkpoint = first_writer(&saved);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Services(AtomicBool::new(false));
            let output = stream(encoding, &V1);
            let mut input = CancelAtEnd(&host, output.input());
            assert!(matches!(
                run(Realm::restore(&host, &policy, &checkpoint, &mut input)),
                Err(SnapshotError::Fault(Fault::Cancelled))
            ));
            host.0.store(false, Ordering::Relaxed);
            let realm = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            let mut latest = Output::new(encoding);
            let current = realm.snapshot(&mut latest).unwrap();
            assert_eq!(current.origin(), SnapshotOrigin::CURRENT);
            for &resource in Resource::ALL {
                assert_eq!(current.budget().used(resource), saved.used(resource));
                assert_eq!(
                    current.budget().policy().limit(resource),
                    policy.limit(resource)
                );
            }
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
            let mut limited = Policy::permissive();
            limited.set(Resource::Fuel, Limit::Finite(9));
            let full = run(Realm::restore(
                &Local,
                &limited,
                &current,
                &mut latest.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(full.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }
    }
}

/// The same ordinal can describe different writers even if the stream
/// version also agrees. Unqualified ordinals stay on the original history.
#[test]
fn writer_collisions() {
    for ordinal in 743..=746 {
        let prior = SnapshotOrigin::historical(ordinal).unwrap();
        let fork = SnapshotOrigin::at(SnapshotAnchor::Stack, ordinal).unwrap();
        assert_eq!(prior.version(), fork.version());
        assert_eq!(prior.writer(), fork.writer());
        assert_ne!(prior.key(), fork.key());
        assert_eq!(
            fork.check_header(7),
            Err(SnapshotMigrationError::HeaderMismatch {
                expected: SnapshotVersion::V4
            })
        );
    }
    let prior = SnapshotOrigin::historical(1325).unwrap();
    let fork = SnapshotOrigin::at(SnapshotAnchor::Realms, 1325).unwrap();
    assert_eq!(prior.version(), fork.version());
    assert_eq!(prior.writer(), fork.writer());
    assert_eq!(prior.key().unwrap().anchor(), SnapshotAnchor::Original);
    assert_ne!(prior, fork);
    assert_ne!(prior.key(), fork.key());
    assert!(SnapshotOrigin::CURRENT.key().is_none());
    assert_eq!(
        SnapshotOrigin::historical(1342),
        Err(SnapshotMigrationError::UnknownWriter)
    );
    let realms = SnapshotOrigin::at(SnapshotAnchor::Realms, 1342).unwrap();
    let threaded = SnapshotOrigin::at(SnapshotAnchor::Threaded, 1342).unwrap();
    let integrated = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1342).unwrap();
    assert_eq!(realms.version(), SnapshotVersion::V11);
    assert_eq!(threaded.version(), SnapshotVersion::V12);
    assert_eq!(integrated.version(), realms.version());
    assert_ne!(integrated.key(), realms.key());
    assert_ne!(integrated.key(), threaded.key());
    assert_ne!(realms, threaded);
    assert_ne!(threaded, SnapshotOrigin::CURRENT);
    assert_eq!(
        threaded.check_header(realms.version().number()),
        Err(SnapshotMigrationError::HeaderMismatch {
            expected: SnapshotVersion::V12
        })
    );
}

/// Recognize each additional history's exact domain. Recognition alone
/// must not publish a restore checkpoint under either resource preset.
#[test]
fn bounded_writer_domains() {
    for anchor in [
        SnapshotAnchor::Stack,
        SnapshotAnchor::Realms,
        SnapshotAnchor::Threaded,
        SnapshotAnchor::Integrated,
    ] {
        for ordinal in 0..=u16::MAX {
            let origin = SnapshotOrigin::at(anchor, ordinal);
            let version = match (anchor, ordinal) {
                (SnapshotAnchor::Stack, 743..=746) => SnapshotVersion::V4,
                (SnapshotAnchor::Realms, 1316..=1390)
                | (SnapshotAnchor::Integrated, 1326..=1417) => SnapshotVersion::V11,
                (SnapshotAnchor::Realms, 1391..=1465)
                | (SnapshotAnchor::Threaded, 1326..=1377)
                | (SnapshotAnchor::Integrated, 1418..=1463) => SnapshotVersion::V12,
                (SnapshotAnchor::Integrated, 1605) => SnapshotVersion::V13,
                _ => {
                    assert_eq!(origin, Err(SnapshotMigrationError::UnknownWriter));
                    continue;
                }
            };
            let origin = origin.unwrap();
            let revision = origin.key().unwrap();
            assert_eq!(revision.anchor(), anchor);
            assert_eq!(revision.ordinal(), ordinal);
            assert_eq!(revision.version(), version);
            assert_eq!(
                revision.is_module_history(),
                anchor == SnapshotAnchor::Integrated && ordinal == 1605
            );
            assert_eq!(origin.check_header(version.number()), Ok(()));
            for policy in [Policy::default(), Policy::permissive()] {
                assert!(matches!(
                    Checkpoint::from_historical_parts(
                        &Local, &Budget::new(&policy), 0, origin, WriterLayout::empty()
                    ),
                    Err(SnapshotError::Migration(SnapshotMigrationError::Incompatible {
                        section: SnapshotSection::Realm, from
                    })) if from == version
                ));
            }
        }
    }
}

/// Relocating the interpreter preserved the primary writer's v12 header.
/// An equal header and ordinal on the other history still identify a different writer.
#[test]
fn relocated_writers_have_distinct_identities() {
    for ordinal in 1430..=1463 {
        let primary = SnapshotOrigin::at(SnapshotAnchor::Integrated, ordinal).unwrap();
        let other = SnapshotOrigin::at(SnapshotAnchor::Realms, ordinal).unwrap();
        assert_ne!(primary.key(), other.key());
        assert_ne!(primary, SnapshotOrigin::CURRENT);
        assert_eq!(primary.version(), other.version());
        for header in [0, 11, 13, u32::MAX] {
            assert_eq!(
                primary.check_header(header),
                Err(SnapshotMigrationError::HeaderMismatch {
                    expected: SnapshotVersion::V12
                })
            );
        }
    }
}

/// A matching header and empty stores still require historical authorization.
/// Only the current checkpoint may reopen its own empty image.
#[test]
fn first_module_writer_requires_section_approval() {
    for writer in 250..=1325 {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        assert!(!origin.key().unwrap().is_module_history());
    }
    let first = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1605).unwrap();
    assert_ne!(first, SnapshotOrigin::CURRENT);
    for wrong in [0, 12, 14, u32::MAX] {
        assert_eq!(
            first.check_header(wrong),
            Err(SnapshotMigrationError::HeaderMismatch {
                expected: SnapshotVersion::V13
            })
        );
    }
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let current = Realm::new(&Local, &policy).snapshot(&mut output).unwrap();
            assert!(current.origin().key().is_none());
            assert_eq!(output.input().read().unwrap(), Some(Atom::U32(13)));
            assert!(matches!(
                Checkpoint::from_historical_parts(
                    &Local,
                    current.budget(),
                    current.bytes(),
                    first,
                    WriterLayout::empty()
                ),
                Err(SnapshotError::Migration(
                    SnapshotMigrationError::Incompatible {
                        section: SnapshotSection::Realm,
                        from: SnapshotVersion::V13
                    }
                ))
            ));
            let restored = run(std::pin::pin!(Realm::restore(
                &Local,
                &policy,
                &current,
                &mut output.input()
            )))
            .unwrap();
            let mut next = Output::new(encoding);
            assert_eq!(
                restored.snapshot(&mut next).unwrap().origin(),
                current.origin()
            );
            assert_eq!(next.bytes(), output.bytes());
        }
    }
}
