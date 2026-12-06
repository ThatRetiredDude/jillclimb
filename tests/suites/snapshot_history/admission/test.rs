//! Hand-authored controls for idle realm framing and authorization.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, Checkpoint, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit,
    Policy, Realm, Resource, SnapshotError, SnapshotMigrationError, SnapshotOrigin, SnapshotReader,
    SnapshotSection, SnapshotWriter, Value, WriterLayout, compile,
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
