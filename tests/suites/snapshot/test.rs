//! Codec and budget boundary tests.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, LayoutError, MigrationError, MigrationIssue, Reader,
    RealmSchema, Section, SnapshotError, SnapshotOrigin, SnapshotRecordError, SnapshotVersion,
    Store, Writer, WriterLayout,
};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

const VERSION: u32 = 1;

#[derive(Default)]
struct TestHost(AtomicBool);

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

#[derive(Clone, Default)]
struct Fields(VecDeque<Atom>);

impl Writer for Fields {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Fields {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

struct Refuse;

impl Writer for Refuse {
    type Error = fmt::Error;

    fn write(&mut self, _: Atom) -> Result<(), fmt::Error> {
        Err(fmt::Error)
    }
}

impl Reader for Refuse {
    type Error = fmt::Error;

    fn read(&mut self) -> Result<Option<Atom>, fmt::Error> {
        Err(fmt::Error)
    }
}

/// A section decoder cannot authorize an extension using a caller-chosen
/// version, even if the numeric base version of the section agrees.
#[test]
fn realm_variants_require_a_realm_decoder() {
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let schema = RealmSchema::RelocatedIntl;
    let saved = Checkpoint::from_live_parts(&host, &budget, 8, schema).unwrap();
    let expected = MigrationError::Live {
        schema,
        section: Section::Realm,
        issue: MigrationIssue::WriterMismatch,
    };
    assert_ne!(saved.origin(), SnapshotOrigin::CURRENT);
    assert_eq!(
        saved.origin().check_header(13),
        Err(MigrationError::HeaderMismatch {
            expected: SnapshotVersion::V14
        }),
    );
    saved.origin().check_header(14).unwrap();
    assert!(matches!(
        Decoder::new(&host, &mut Refuse, &saved, &policy, 14),
        Err(SnapshotError::Migration(error)) if error == expected
    ));
    assert!(expected.source().is_none());
    assert_eq!(
        expected.to_string(),
        "snapshot RelocatedIntl Realm has a record inconsistent with the authorized writer"
    );
}

/// Field types preserve signed zero, UTF-16 code units and handle identities.
#[test]
fn round_trip() {
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let values = [
        Value::Undefined,
        Value::Null,
        Value::Boolean(false),
        Value::Boolean(true),
        Value::Number(-0.0),
        Value::Number(f64::NAN),
        Value::String(StringId::new(1)),
        Value::Object(ObjectId::new(2)),
        Value::Object(ObjectId::new(2)),
        Value::Symbol(SymbolId::new(3)),
        Value::BigInt(BigIntId::new(4)),
    ];
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.u16(0xdfff).unwrap();
    out.flag(true).unwrap();
    out.size(values.len()).unwrap();
    for v in values {
        out.value(v).unwrap();
    }
    let checkpoint = out.finish().unwrap();
    let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(checkpoint.origin(), SnapshotOrigin::CURRENT);
    assert_eq!(input.origin(), checkpoint.origin());
    assert_eq!(input.u16().unwrap(), 0xdfff);
    assert!(input.flag().unwrap());
    assert_eq!(input.size().unwrap(), values.len());
    for v in values {
        let actual = input.value().unwrap();
        match (v, actual) {
            (Value::Number(expected), Value::Number(number)) => {
                assert_eq!(expected.to_bits(), number.to_bits())
            }
            _ => assert_eq!(actual, v),
        }
    }
    input.finish().unwrap();
}

/// The saved ceilings and cumulative usage survive a more permissive host.
/// A stricter override must accommodate spent work before the codec runs.
#[test]
fn authority_stays_outside_the_stream() {
    let host = TestHost::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(10));
    let mut budget = Budget::new(&policy);
    budget.charge(&host, Resource::Fuel, 9).unwrap();
    budget.charge(&host, Resource::Jobs, 1).unwrap();
    budget.charge(&host, Resource::Modules, 2).unwrap();
    budget.charge(&host, Resource::MemoryBytes, 16).unwrap();
    let mut tape = Fields::default();
    let checkpoint = Encoder::new(&host, &mut tape, &budget, VERSION)
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!(tape.0, [Atom::U32(VERSION)]);
    assert_eq!(checkpoint.bytes(), 4);
    assert_eq!(checkpoint.budget().used(Resource::Fuel), 9);

    let mut stricter = Policy::permissive();
    stricter.set(Resource::Fuel, Limit::Finite(8));
    assert!(matches!(
        Decoder::new(&host, &mut tape, &checkpoint, &stricter, VERSION),
        Err(SnapshotError::Fault(Fault::Exhausted(Resource::Fuel)))
    ));
    let (input, mut state) = Decoder::new(
        &host,
        &mut tape,
        &checkpoint,
        &Policy::permissive(),
        VERSION,
    )
    .unwrap();
    for &resource in Resource::ALL {
        assert_eq!(input.expected(resource), budget.used(resource));
    }
    assert_eq!(state.used(Resource::Modules), 0);
    state.charge(&host, Resource::Modules, 1).unwrap();
    assert_eq!(input.expected(Resource::Modules), 2);
    assert_eq!(input.expected(Resource::Jobs), 1);
    assert_eq!(checkpoint.budget().used(Resource::MemoryBytes), 16);
    assert_eq!(state.used(Resource::MemoryBytes), 0);
    input.require_memory(&state, 16).unwrap();
    state.charge(&host, Resource::MemoryBytes, 1).unwrap();
    assert_eq!(
        input.require_memory(&state, 16),
        Err(SnapshotError::Record(SnapshotRecordError::Usage(
            Resource::MemoryBytes
        )))
    );
    assert_eq!(
        input.require_memory(&state, usize::MAX),
        Err(SnapshotError::Record(SnapshotRecordError::Size))
    );
    input.finish().unwrap();
    assert_eq!(state.policy(), &policy);
    assert_eq!(state.used(Resource::Jobs), 0);
    state.charge(&host, Resource::Fuel, 1).unwrap();
    assert_eq!(
        state.charge(&host, Resource::Fuel, 1),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert!(matches!(
        Checkpoint::from_trusted_parts(&host, &state, 4),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Inclusive work and byte ceilings apply to each operation, even with other
/// quotas disabled. Refused exports do not consume realm fuel.
#[test]
fn inclusive_quotas() {
    let host = TestHost::default();
    for (resource, needed) in [(Resource::SnapshotBytes, 6), (Resource::SnapshotWork, 3)] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(needed));
        let budget = Budget::new(&policy);
        let mut tape = Fields::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
        out.work(1).unwrap();
        out.u16(1).unwrap();
        let checkpoint = out.finish().unwrap();
        let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
        input.work(1).unwrap();
        input.u16().unwrap();
        input.finish().unwrap();

        let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
        out.work(1).unwrap();
        out.u16(1).unwrap();
        assert_eq!(
            out.u8(1),
            Err(SnapshotError::Fault(Fault::Exhausted(resource)))
        );
        assert_eq!(
            out.finish().unwrap_err(),
            SnapshotError::Fault(Fault::Exhausted(resource))
        );
        assert_eq!(budget.used(Resource::Fuel), 0);

        policy.set(resource, Limit::Finite(0));
        assert!(
            matches!(Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION),
            Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
        );
        let zero = Budget::new(&policy);
        assert!(matches!(Encoder::new(&host, &mut tape, &zero, VERSION),
            Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource));
    }
}

/// Corrupt type tags, unknown versions, incomplete fields and trailing data
/// fail without changing the trusted checkpoint.
#[test]
fn rejects_malformed() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.u8(9).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut wrong_version = tape.clone();
    assert!(matches!(
        Decoder::new(&host, &mut wrong_version, &checkpoint, &policy, VERSION + 1),
        Err(SnapshotError::Version)
    ));
    for probe in 0..3 {
        let mut data = tape.clone();
        let (mut input, _) = Decoder::new(&host, &mut data, &checkpoint, &policy, VERSION).unwrap();
        let (error, expected) = match probe {
            0 => (input.value().unwrap_err(), SnapshotRecordError::ValueTag),
            1 => (input.flag().unwrap_err(), SnapshotRecordError::Flag),
            _ => (input.u64().unwrap_err(), SnapshotRecordError::FieldType),
        };
        assert_eq!(error, SnapshotError::Record(expected));
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<SnapshotRecordError>(),
            Some(&expected)
        );
    }
    let mut short = tape.clone();
    short.0.pop_back();
    let (mut input, _) = Decoder::new(&host, &mut short, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(
        input.require_remaining(usize::MAX),
        Err(SnapshotError::Incomplete)
    );
    assert_eq!(input.u8(), Err(SnapshotError::Incomplete));

    tape.0.push_back(Atom::U8(0));
    let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    input.u8().unwrap();
    assert_eq!(input.finish(), Err(SnapshotError::Trailing));
}

/// Messages do not interpolate guest-controlled codec or host text.
/// Embedders can still inspect the original concrete cause.
#[test]
fn private_error_sources() {
    let codec: SnapshotError<Infallible, _> =
        SnapshotError::Codec(std::io::Error::other("private text"));
    assert_eq!(codec.to_string(), "snapshot codec failure");
    assert!(codec.source().unwrap().is::<std::io::Error>());
    let host: SnapshotError<_, Infallible> =
        SnapshotError::Fault(Fault::Host(std::io::Error::other("private text")));
    assert_eq!(host.to_string(), "host failure");
    let fault = host.source().unwrap();
    assert!(fault.is::<Fault<std::io::Error>>());
    assert!(fault.source().unwrap().is::<std::io::Error>());
}

/// Unaccounted frames and host calls block export. Codec errors keep their
/// type, and cancellation is polled even in the permissive preset.
#[test]
fn busy_refusal_and_cancellation() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut tape = Fields::default();
    for resource in [Resource::HostOperations, Resource::Frames] {
        let guard = budget.reserve(&host, resource, 1).unwrap();
        assert!(matches!(
            Encoder::new(&host, &mut tape, &guard, VERSION),
            Err(SnapshotError::Busy)
        ));
    }
    host.0.store(true, Relaxed);
    assert!(matches!(
        Encoder::new(&host, &mut tape, &budget, VERSION),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    host.0.store(false, Relaxed);
    budget.check(&host).unwrap();
    assert!(tape.0.is_empty());
    let Err(error) = Encoder::new(&host, &mut Refuse, &budget, VERSION) else {
        panic!("writer refusal ignored")
    };
    assert!(error.source().unwrap().is::<fmt::Error>());

    let out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    host.0.store(true, Relaxed);
    assert!(matches!(
        out.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    host.0.store(false, Relaxed);
    tape.0.clear();
    let checkpoint = Encoder::new(&host, &mut tape, &budget, VERSION)
        .unwrap()
        .finish()
        .unwrap();
    let Err(error) = Decoder::new(&host, &mut Refuse, &checkpoint, &policy, VERSION) else {
        panic!("reader refusal ignored")
    };
    assert!(error.source().unwrap().is::<fmt::Error>());
    let (input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    host.0.store(true, Relaxed);
    assert!(matches!(
        input.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
}

/// Only the exact number of parked frames can be captured. Any active
/// host service prevents export even when the number of frames matches.
#[test]
fn parked_frames() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut tape = Fields::default();
    budget.charge(&host, Resource::Frames, 2).unwrap();
    for count in [0, 1, 3] {
        assert!(matches!(
            Encoder::with_suspensions(&host, &mut tape, &budget, VERSION, count),
            Err(SnapshotError::Busy)
        ));
    }
    let service = budget.reserve(&host, Resource::HostOperations, 1).unwrap();
    assert!(matches!(
        Encoder::with_suspensions(&host, &mut tape, &service, VERSION, 2),
        Err(SnapshotError::Busy)
    ));
    drop(service);
    assert!(tape.0.is_empty());
    let checkpoint = Encoder::with_suspensions(&host, &mut tape, &budget, VERSION, 2)
        .unwrap()
        .finish()
        .unwrap();
    let (input, state) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(input.expected(Resource::Frames), 2);
    assert_eq!(state.used(Resource::Frames), 0);
    input.finish().unwrap();
}

/// A migration failure retains its type through the public error chain
/// without disclosing a guest-supplied header.
#[test]
fn migration_cause() {
    let origin = SnapshotOrigin::historical(313).unwrap();
    let cause = origin.check_header(u32::MAX).unwrap_err();
    let error: SnapshotError<Infallible, Infallible> = cause.into();
    assert_eq!(error, SnapshotError::Migration(cause));
    assert_eq!(error.to_string(), "expected snapshot V1");
    assert_eq!(
        error.source().unwrap().downcast_ref::<MigrationError>(),
        Some(&cause)
    );
}

/// The authenticated writer comes from the embedder. A custom codec
/// cannot reinterpret historical authority by choosing its own header.
#[test]
fn custom_envelopes_reject_history() {
    let host = TestHost::default();
    let origin = SnapshotOrigin::historical(595).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut saved = Budget::new(&policy);
        saved.charge(&host, Resource::Fuel, 453_689).unwrap();
        assert!(matches!(
            Checkpoint::from_historical_parts(
                &host,
                &saved,
                4,
                SnapshotOrigin::CURRENT,
                WriterLayout::empty()
            ),
            Err(SnapshotError::Migration(MigrationError::UnknownWriter))
        ));
        host.0.store(true, Relaxed);
        assert!(matches!(
            Checkpoint::from_historical_parts(&host, &saved, 4, origin, WriterLayout::empty()),
            Err(SnapshotError::Fault(Fault::Cancelled))
        ));
        host.0.store(false, Relaxed);
        let checkpoint =
            Checkpoint::from_historical_parts(&host, &saved, 4, origin, WriterLayout::empty())
                .unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Fuel), 453_689);
        for version in [4, SnapshotOrigin::CURRENT.version().number()] {
            let mut input = Fields::default();
            input.0.push_back(Atom::U32(version));
            assert!(matches!(
                Decoder::new(&host, &mut input, &checkpoint, &policy, version),
                Err(SnapshotError::Migration(MigrationError::Incompatible {
                    section: Section::Realm,
                    from: SnapshotVersion::V4,
                }))
            ));
            assert_eq!(input.0.len(), 1);
        }
    }
}

/// A current decoder permits no migration of capacities. Checked size
/// arithmetic, saved memory and every live counter still constrain restore.
#[test]
fn current_store_boundaries() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut saved = Budget::new(&policy);
    saved.charge(&host, Resource::MemoryBytes, 8).unwrap();
    let mut fields = Fields::default();
    let checkpoint = Encoder::new(&host, &mut fields, &saved, VERSION)
        .unwrap()
        .finish()
        .unwrap();
    let (mut input, mut restored) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, VERSION).unwrap();
    let invalid = SnapshotError::Record(SnapshotRecordError::Usage(Resource::MemoryBytes));
    assert_eq!(
        input
            .require_store::<u32>(&restored, Store::Heap, 3, 3)
            .unwrap_err(),
        invalid
    );
    assert_eq!(
        input
            .require_store::<u32>(&restored, Store::Heap, 1, 2)
            .unwrap_err(),
        invalid
    );
    assert_eq!(input.require_bytes(&restored, 7, 8).unwrap_err(), invalid);
    assert_eq!(
        input
            .require_store_with_bytes::<u32>(&restored, Store::Heap, 1, 1, 5)
            .unwrap_err(),
        invalid
    );
    assert_eq!(
        input.require_store_with_bytes::<u32>(&restored, Store::Heap, 1, 1, usize::MAX),
        Err(SnapshotError::Record(SnapshotRecordError::Size))
    );
    assert_eq!(
        input.require_store::<u32>(&restored, Store::Heap, usize::MAX, usize::MAX),
        Err(SnapshotError::Record(SnapshotRecordError::Size))
    );
    assert_eq!(input.reconcile(&restored).unwrap_err(), invalid);
    input
        .require_store::<u32>(&restored, Store::Heap, 1, 1)
        .unwrap();
    restored.charge(&host, Resource::MemoryBytes, 4).unwrap();
    input.require_bytes(&restored, 4, 4).unwrap();
    restored.charge(&host, Resource::MemoryBytes, 4).unwrap();
    input.reconcile(&restored).unwrap();
    input.finish().unwrap();
}

/// A synthetic historical header exercises storage accounting alone. An
/// excessive combined size consumes work but leaves the ledger intact.
#[test]
fn historical_companion_bytes() {
    let host = TestHost::default();
    let origin = SnapshotOrigin::historical(595).unwrap();
    let mut header_work = 1;
    let mut version = origin.version();
    while let Some(next) = version.next() {
        header_work += 1;
        version = next;
    }
    for policy in [Policy::default(), Policy::permissive()] {
        let mut saved = Budget::new(&policy);
        saved.charge(&host, Resource::MemoryBytes, 14).unwrap();
        let mut layout = WriterLayout::empty();
        layout.set(Store::Heap, 5);
        let checkpoint =
            Checkpoint::from_historical_parts(&host, &saved, 4, origin, layout).unwrap();
        let mut ceiling = policy.clone();
        // Two extents per attempt and one final reconciliation.
        ceiling.set(Resource::SnapshotWork, Limit::Finite(header_work + 5));
        let mut tape = Fields([Atom::U32(4)].into());
        let (mut input, mut budget) =
            Decoder::realm(&host, &mut tape, &checkpoint, &ceiling).unwrap();
        assert_eq!(
            input.require_store_with_bytes::<u64>(&budget, Store::Heap, 2, 2, 5),
            Err(SnapshotError::Migration(MigrationError::Layout {
                at: 595,
                cause: LayoutError::SourceExtent,
            }))
        );
        input
            .require_store_with_bytes::<u64>(&budget, Store::Heap, 2, 2, 4)
            .unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        budget.charge(&host, Resource::MemoryBytes, 20).unwrap();
        input.reconcile(&budget).unwrap();
        let work = input.defer_work().unwrap();
        assert_eq!(work.remaining(), Ok(Limit::Finite(0)));
        work.complete(0).unwrap();
        input.finish().unwrap();
    }
}

/// A memory migration error retains the failing writer and local cause
/// through the public error without exposing data from the guest stream.
#[test]
fn layout_error_chain() {
    let cause = LayoutError::MissingWidth(Store::Heap);
    let error: SnapshotError<Infallible, Infallible> =
        MigrationError::Layout { at: 595, cause }.into();
    let step = error.source().unwrap();
    assert!(step.is::<MigrationError>());
    assert_eq!(
        step.source().unwrap().downcast_ref::<LayoutError>(),
        Some(&cause)
    );
    assert_eq!(
        error.to_string(),
        "snapshot storage at writer 595: missing historical Heap width"
    );
}

/// Historical admission charges the header and every real upgrade before
/// the caller can read a child record. A codec never selects the origin.
#[test]
fn bounded_history() {
    let host = TestHost::default();
    let saved = Budget::new(&Policy::permissive());
    // Header plus edges through 1, 2, 3, 4, 5, 8, 9, 11, 12 and 13.
    // Explicit costs detect missing or repeated charges at each origin.
    for (writer, required) in [
        (266, 10),
        (315, 9),
        (454, 8),
        (595, 7),
        (796, 6),
        (800, 5),
        (1175, 4),
        (1325, 3),
    ] {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let expected = origin.version();
        let cp = Checkpoint::from_historical_parts(&host, &saved, 4, origin, WriterLayout::empty())
            .unwrap();
        for limit in 0..=required + 1 {
            let mut policy = Policy::permissive();
            policy.set(Resource::SnapshotWork, Limit::Finite(limit));
            let mut tape = Fields([Atom::U32(expected.number())].into());
            let result = Decoder::realm(&host, &mut tape, &cp, &policy);
            if limit >= required {
                let (input, budget) = result.unwrap();
                assert_eq!(input.origin(), origin);
                assert_eq!(
                    budget.policy().limit(Resource::SnapshotWork),
                    Limit::Finite(limit)
                );
                input.finish().unwrap();
            } else {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Exhausted(
                        Resource::SnapshotWork
                    )))
                ));
                assert_eq!(tape.0.len(), usize::from(limit == 0));
            }
        }
        for header in (0..=14).chain([u32::MAX]) {
            if header == expected.number() {
                continue;
            }
            let mut tape = Fields([Atom::U32(header), Atom::U8(1)].into());
            let error = Decoder::realm(&host, &mut tape, &cp, saved.policy())
                .err()
                .unwrap();
            assert_eq!(
                error,
                SnapshotError::Migration(MigrationError::HeaderMismatch { expected })
            );
            assert_eq!(tape.0, [Atom::U8(1)]);
        }
    }
}

/// A nested verifier can spend only what remains on this stream. Failed
/// or dropped verification cannot resume with the same uncharged balance.
#[test]
fn nested_verification_reserves_remaining_snapshot_work() {
    let host = TestHost::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let budget = Budget::new(&policy);
        let mut tape = Fields::default();
        let checkpoint = Encoder::new(&host, &mut tape, &budget, VERSION)
            .unwrap()
            .finish()
            .unwrap();
        policy.set(Resource::SnapshotWork, Limit::Finite(4));
        for units in [0, 3, 4] {
            let mut copy = tape.clone();
            let (mut input, _) =
                Decoder::new(&host, &mut copy, &checkpoint, &policy, VERSION).unwrap();
            let verification = input.defer_work().unwrap();
            assert_eq!(verification.remaining().unwrap(), Limit::Finite(3));
            let result = verification.complete(units);
            if units <= 3 {
                result.unwrap();
                input.work(3 - units).unwrap();
                input.finish().unwrap();
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::SnapshotWork)));
                assert_eq!(
                    input.finish(),
                    Err(SnapshotError::Fault(Fault::Exhausted(
                        Resource::SnapshotWork
                    )))
                );
            }
        }
        let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
        drop(input.defer_work().unwrap());
        assert_eq!(
            input.finish(),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
    }
}

/// Final installation is unavailable until the exact stream is consumed.
#[test]
fn completion_requires_exact_end_of_input() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.u8(19).unwrap();
    let saved = out.finish().unwrap();
    let mut copy = tape.clone();
    let (input, _) = Decoder::new(&host, &mut copy, &saved, &policy, VERSION).unwrap();
    assert_eq!(
        input.finish_with(|_| panic!("unread payload")),
        Err(SnapshotError::Incomplete)
    );
    tape.write(Atom::U8(77)).unwrap();
    let (mut input, _) = Decoder::new(&host, &mut tape, &saved, &policy, VERSION).unwrap();
    assert_eq!(input.u8().unwrap(), 19);
    assert_eq!(
        input.finish_with(|_| panic!("trailing field")),
        Err(SnapshotError::Trailing)
    );
}

/// Completion retains the spent meter. An ignored stop still takes
/// precedence over a later cancellation or callback error.
#[test]
fn completion_keeps_the_first_terminal_error() {
    let host = TestHost::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let budget = Budget::new(&policy);
        let mut tape = Fields::default();
        let saved = Encoder::new(&host, &mut tape, &budget, VERSION)
            .unwrap()
            .finish()
            .unwrap();
        policy.set(Resource::SnapshotWork, Limit::Finite(3));
        for (spend, cancel, expected) in [
            (2, false, Ok(())),
            (2, true, Err(SnapshotError::Fault(Fault::Cancelled))),
            (
                3,
                true,
                Err(SnapshotError::Fault(Fault::Exhausted(
                    Resource::SnapshotWork,
                ))),
            ),
        ] {
            let mut fields = tape.clone();
            let (input, _) = Decoder::new(&host, &mut fields, &saved, &policy, VERSION).unwrap();
            let result = input.finish_with(|done| {
                assert_eq!(done.origin(), saved.origin());
                let charged = done.into_traversal().spend(spend);
                host.0.store(cancel, Relaxed);
                if charged.is_err() {
                    return Err(SnapshotError::Invalid);
                }
                Ok(())
            });
            host.0.store(false, Relaxed);
            assert_eq!(result, expected);
        }
    }
}
