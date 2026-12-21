//! Codec and budget boundary tests.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource, live};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, FieldKind, OLDEST_SNAPSHOT_VERSION, Reader,
    SNAPSHOT_VERSION, Schema, Snapshot, SnapshotError, SnapshotRecordError, Structure,
    StructureCallback, ValidateSnapshot, Writer,
};
use jillclimb_snapshot_derive::Snapshot;
use jillclimb_value::{ObjectId, StringId, SymbolId, Value};

const VERSION: u32 = 1;
// This experimental writer did not share the v34 storage layout.
const TAGGED_STORAGE_VERSION: u32 = 0x0001_0022;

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

#[derive(Default)]
struct Structured {
    fields: Fields,
    events: VecDeque<Structure>,
}

impl Writer for Structured {
    type Error = Infallible;

    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|codec, event| {
        codec.events.push_back(event);
        Ok(())
    });

    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.fields.write(atom)
    }
}

impl Reader for Structured {
    type Error = fmt::Error;

    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|codec, event| {
        if codec.events.pop_front() == Some(event) {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    });

    fn read(&mut self) -> Result<Option<Atom>, fmt::Error> {
        Ok(self.fields.0.pop_front())
    }
}

#[derive(Debug, Eq, PartialEq, Snapshot)]
struct Cursor {
    mode: Mode,
    bounds: Bounds,
    active: bool,
}

#[derive(Debug, Eq, PartialEq, Snapshot)]
enum Mode {
    #[snapshot(tag = 7)]
    Forward,
    #[snapshot(tag = 2)]
    Backward,
}

#[derive(Debug, Eq, PartialEq, Snapshot)]
#[snapshot(validate)]
struct Bounds {
    #[snapshot(rename = "start")]
    first: u32,
    end: u32,
}

impl ValidateSnapshot for Bounds {
    fn validate_snapshot(&self) -> bool {
        self.first <= self.end
    }
}

/// The schema, structured codec and positional stream must agree even if
/// Rust field names change or the wire tags are not declaration indices.
#[test]
fn derived_record() {
    assert_eq!(
        Cursor::SCHEMA,
        Schema::Record(&[
            ("mode", Schema::Enum(&[("Forward", 7), ("Backward", 2)])),
            (
                "bounds",
                Schema::Record(&[
                    ("start", Schema::Scalar(FieldKind::U32)),
                    ("end", Schema::Scalar(FieldKind::U32)),
                ]),
            ),
            ("active", Schema::Scalar(FieldKind::Flag)),
        ])
    );
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    for (mode, tag) in [(Mode::Forward, 7), (Mode::Backward, 2)] {
        let cursor = Cursor {
            mode,
            bounds: Bounds { first: 4, end: 9 },
            active: true,
        };
        let mut stream = Structured::default();
        let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
        cursor.write_snapshot(&mut out, "cursor").unwrap();
        let checkpoint = out.finish().unwrap();
        assert_eq!(checkpoint.bytes(), 14);
        assert_eq!(
            stream.fields.0,
            [
                Atom::U32(VERSION),
                Atom::U8(tag),
                Atom::U32(4),
                Atom::U32(9),
                Atom::U8(1),
            ]
        );
        assert_eq!(
            stream.events,
            [
                Structure::Begin("standalone"),
                Structure::Field("version", FieldKind::U32),
                Structure::Begin("cursor"),
                Structure::Field("mode", FieldKind::U8),
                Structure::Begin("bounds"),
                Structure::Field("start", FieldKind::U32),
                Structure::Field("end", FieldKind::U32),
                Structure::End,
                Structure::Field("active", FieldKind::Flag),
                Structure::End,
                Structure::End,
            ]
        );
        let (mut input, _) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
        assert_eq!(Cursor::read_snapshot(&mut input, "cursor").unwrap(), cursor);
        input.finish().unwrap();
        assert!(stream.events.is_empty());
    }
}

/// Unknown tags and invalid nested records must fail before the next field.
#[test]
fn derived_rejections() {
    let host = TestHost::default();
    let policy = Policy::default();
    let checkpoint = Checkpoint::from_trusted_parts(&host, &Budget::new(&policy), 14).unwrap();
    for (tag, start, remaining) in [(0, 1, 3), (7, 3, 1)] {
        let mut stream = Fields(
            [
                Atom::U32(VERSION),
                Atom::U8(tag),
                Atom::U32(start),
                Atom::U32(2),
                Atom::U8(0),
            ]
            .into(),
        );
        let (mut input, _) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
        assert_eq!(
            Cursor::read_snapshot(&mut input, "cursor"),
            Err(SnapshotError::Invalid)
        );
        assert_eq!(stream.0.len(), remaining);
    }
}

/// A codec error closing the record takes precedence over semantic rejection.
#[test]
fn derived_codec_refusal() {
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let mut stream = Structured::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    Bounds { first: 2, end: 1 }
        .write_snapshot(&mut out, "bounds")
        .unwrap();
    let checkpoint = out.finish().unwrap();
    stream.events.pop_back();
    stream.events.pop_back();
    let (mut input, _) = Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(
        Bounds::read_snapshot(&mut input, "bounds"),
        Err(SnapshotError::Codec(fmt::Error))
    );
}

/// A host can insist on names and nesting without changing the logical
/// extent or the atoms that a positional host would see.
#[test]
fn structured_fields() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let mut stream = Structured::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    out.named_value("item", Value::Number(-0.0)).unwrap();
    let checkpoint = out.finish().unwrap();
    assert_eq!(checkpoint.bytes(), 13);
    assert_eq!(
        stream.fields.0,
        [Atom::U32(VERSION), Atom::U8(4), Atom::U64(1 << 63)]
    );
    assert_eq!(
        stream.events,
        [
            Structure::Begin("standalone"),
            Structure::Field("version", FieldKind::U32),
            Structure::Begin("item"),
            Structure::Field("tag", FieldKind::U8),
            Structure::Field("number_bits", FieldKind::U64),
            Structure::End,
            Structure::End,
        ]
    );
    let (mut input, _) = Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    input.named_value("item").unwrap();
    input.finish().unwrap();
    assert!(stream.events.is_empty());
}

/// A codec may refuse a field before reading its value. A nested parser
/// cannot swallow that error and let the next atom stand in for the field.
#[test]
fn refused_field() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let mut stream = Structured::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    out.named_u32("count", 5).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, _) = Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    let result = input.fields(|fields| {
        assert_eq!(fields.named_u32("capacity"), Err(SnapshotError::Codec(())));
        assert_eq!(fields.u32(), Err(SnapshotError::Codec(())));
        Ok(())
    });
    assert!(matches!(result, Err(SnapshotError::Codec(fmt::Error))));
    assert_eq!(stream.fields.0, [Atom::U32(5)]);
}

/// A version without a migration path must fail before the first section.
#[test]
fn unsupported_realm_version() {
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let saved = Checkpoint::from_trusted_parts(&host, &budget, 5).unwrap();
    for version in [
        0,
        OLDEST_SNAPSHOT_VERSION - 1,
        31,
        SNAPSHOT_VERSION + 1,
        TAGGED_STORAGE_VERSION,
        u32::MAX,
    ] {
        let mut fields = Fields([Atom::U32(version), Atom::U8(42)].into());
        assert!(matches!(
            Decoder::realm(&host, &mut fields, &saved, &policy),
            Err(SnapshotError::Version)
        ));
        assert_eq!(fields.0, [Atom::U8(42)]);
    }
}

/// Realm migrations cannot relax framing for separately versioned records.
#[test]
fn standalone_version_is_exact() {
    let host = TestHost::default();
    let policy = Policy::default();
    let saved = Checkpoint::from_trusted_parts(&host, &Budget::new(&policy), 5).unwrap();
    let mut fields = Fields([Atom::U32(26), Atom::U8(42)].into());
    assert!(matches!(
        Decoder::new(&host, &mut fields, &saved, &policy, 27),
        Err(SnapshotError::Version)
    ));
    assert_eq!(fields.0, [Atom::U8(42)]);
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
        Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(4)),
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
    assert_eq!(input.u16().unwrap(), 0xdfff);
    assert!(input.flag().unwrap());
    assert_eq!(input.size().unwrap(), values.len());
    for v in values {
        let actual = input.value().unwrap();
        match (v, actual) {
            (Value::Number(expected), Value::Number(number)) => {
                assert_eq!(expected.to_bits(), number.to_bits())
            }
            (Value::BigInt(old), Value::BigInt(new)) => {
                assert_eq!(old.index(), new.index());
                assert_ne!(old, new);
            }
            _ => assert_eq!(actual, v),
        }
    }
    input.finish().unwrap();
}

/// The saved ceilings and cumulative usage survive a more permissive host.
/// A lower fuel limit preserves the spent count with zero remaining credit.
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
    let mut limited = tape.clone();
    let (input, state) =
        Decoder::new(&host, &mut limited, &checkpoint, &stricter, VERSION).unwrap();
    assert_eq!(state.used(Resource::Fuel), 9);
    assert_eq!(state.policy().limit(Resource::Fuel), Limit::Finite(9));
    input.finish().unwrap();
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
        assert_eq!(input.finish(), Err(SnapshotError::Incomplete));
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

/// Embedders can distinguish bad framing, versions and links without
/// including any part of the saved guest program in a diagnostic.
#[test]
fn snapshot_diagnostics() {
    type Failure = SnapshotError<Infallible, Infallible>;
    for (failure, message) in [
        (Failure::Busy, "instance is busy"),
        (Failure::Version, "incompatible snapshot version"),
        (Failure::Incomplete, "incomplete snapshot"),
        (Failure::Trailing, "trailing snapshot data"),
        (Failure::Invalid, "invalid snapshot data"),
        (Failure::Unbound, "unbound snapshot capability"),
    ] {
        assert_eq!(failure.to_string(), message);
        assert!(failure.source().is_none());
    }
    for reason in [
        SnapshotRecordError::FieldType,
        SnapshotRecordError::Flag,
        SnapshotRecordError::ValueTag,
        SnapshotRecordError::Size,
        SnapshotRecordError::Usage(Resource::Modules),
        SnapshotRecordError::RealmFlag,
        SnapshotRecordError::MissingImportGraph,
        SnapshotRecordError::Reference,
    ] {
        let failure = Failure::from(reason);
        assert_eq!(failure.to_string(), reason.to_string());
        assert_eq!(failure.source().unwrap().downcast_ref(), Some(&reason));
    }
}

/// Unaccounted frames block export. Codec errors keep their
/// type, and cancellation is polled even in the permissive preset.
#[test]
fn busy_refusal_and_cancellation() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut tape = Fields::default();
    {
        let guard = budget.reserve(&host, live::Frames, 1).unwrap();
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

/// Only the exact number of parked frames can be captured.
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

/// Checked size arithmetic and saved usage constrain restored allocations.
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
    let (input, mut restored) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, VERSION).unwrap();
    let invalid = SnapshotError::Record(SnapshotRecordError::Usage(Resource::MemoryBytes));
    assert_eq!(
        input.require_store::<u32>(&restored, 3).unwrap_err(),
        invalid
    );
    assert_eq!(
        input.require_store::<u32>(&restored, usize::MAX),
        Err(SnapshotError::Record(SnapshotRecordError::Size))
    );
    assert_eq!(input.reconcile(&restored).unwrap_err(), invalid);
    input.require_store::<u32>(&restored, 1).unwrap();
    restored.charge(&host, Resource::MemoryBytes, 4).unwrap();
    assert_eq!(input.require_memory(&restored, 5).unwrap_err(), invalid);
    assert_eq!(
        input.require_memory(&restored, usize::MAX),
        Err(SnapshotError::Record(SnapshotRecordError::Size))
    );
    input.require_memory(&restored, 4).unwrap();
    restored.charge(&host, Resource::MemoryBytes, 4).unwrap();
    input.reconcile(&restored).unwrap();
    input.finish().unwrap();
}

/// A codec error can leave a partial field. A caller that discards the
/// error must not receive a checkpoint from this attempt.
#[test]
fn failed_field_invalidates_export() {
    struct HeaderOnly;

    impl Writer for HeaderOnly {
        type Error = fmt::Error;

        fn write(&mut self, atom: Atom) -> Result<(), fmt::Error> {
            if atom == Atom::U32(VERSION) {
                Ok(())
            } else {
                Err(fmt::Error)
            }
        }
    }

    let host = TestHost::default();
    let budget = Budget::new(&Policy::default());
    let mut writer = HeaderOnly;
    let mut stream = Encoder::new(&host, &mut writer, &budget, VERSION).unwrap();
    assert!(matches!(stream.u8(42), Err(SnapshotError::Codec(_))));
    assert!(matches!(
        stream.u32(VERSION),
        Err(SnapshotError::Incomplete)
    ));
    assert!(matches!(stream.finish(), Err(SnapshotError::Incomplete)));
}

/// A reader might have consumed part of a refused field. Neither a
/// nested reader nor the next record may resume from that offset.
#[test]
fn failed_field_invalidates_import() {
    struct Interrupted(usize);

    impl Reader for Interrupted {
        type Error = fmt::Error;

        fn read(&mut self) -> Result<Option<Atom>, fmt::Error> {
            self.0 += 1;
            match self.0 {
                1 => Ok(Some(Atom::U32(VERSION))),
                2 => Err(fmt::Error),
                3 => Ok(Some(Atom::U8(42))),
                _ => Ok(None),
            }
        }
    }

    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let saved = Checkpoint::from_trusted_parts(&host, &budget, 5).unwrap();
    let mut reader = Interrupted(0);
    let (mut input, _) = Decoder::new(&host, &mut reader, &saved, &policy, VERSION).unwrap();
    let result = input.fields(|fields| {
        let _ = fields.u8();
        let _ = fields.u8();
        Ok(())
    });
    assert!(matches!(result, Err(SnapshotError::Codec(_))));
    assert!(matches!(input.u8(), Err(SnapshotError::Incomplete)));
    assert!(matches!(input.finish(), Err(SnapshotError::Incomplete)));
    assert_eq!(reader.0, 2);
}

/// A refused atom cannot be skipped, even by a nested reader that returns success.
#[test]
fn malformed_field_retires_input() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.u8(1).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut changed = tape.clone();
    changed.0.insert(1, Atom::U64(0));
    let (mut input, _) = Decoder::new(&host, &mut changed, &checkpoint, &policy, VERSION).unwrap();
    let result = input.fields(|fields| {
        assert_eq!(fields.u8(), Err(SnapshotError::Incomplete));
        let _ = fields.u8();
        Ok(())
    });
    assert_eq!(input.finish(), Err(SnapshotError::Incomplete));
    assert_eq!(result, Err(SnapshotError::Incomplete));
    assert_eq!(changed.0.front(), Some(&Atom::U8(1)));

    let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    assert!(input.flag().unwrap());
    input.finish().unwrap();
}

/// Identical checkpoints cannot reconcile a different, less restrictive receiver.
#[test]
fn storage_preflight_and_reconciliation_keep_the_receiver() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    budget.charge(&host, Resource::MemoryBytes, 4).unwrap();
    let mut fields = Fields::default();
    let checkpoint = Encoder::new(&host, &mut fields, &budget, VERSION)
        .unwrap()
        .finish()
        .unwrap();
    let mut other = fields.clone();
    let mut strict = Policy::default();
    strict.set(Resource::MemoryBytes, Limit::Finite(0));
    let (input, mut limited) =
        Decoder::new(&host, &mut fields, &checkpoint, &strict, VERSION).unwrap();
    let (peer, mut full) = Decoder::new(&host, &mut other, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(
        limited.charge(&host, Resource::MemoryBytes, 4),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    );
    assert_eq!(
        input.require_memory(&full, 4),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    peer.require_memory(&full, 4).unwrap();
    full.charge(&host, Resource::MemoryBytes, 4).unwrap();
    assert_eq!(
        input.reconcile(&full),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    peer.reconcile(&full).unwrap();
    peer.finish().unwrap();
    input.finish().unwrap();
}

/// A codec that stops the export cannot acknowledge the final atom.
#[test]
fn writer_cancellation_retires_the_stream() {
    struct Cancel<'a>(&'a AtomicBool);
    impl Writer for Cancel<'_> {
        type Error = Infallible;

        fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
            if matches!(atom, Atom::U8(_)) {
                self.0.store(true, Relaxed);
            }
            Ok(())
        }
    }

    let host = TestHost::default();
    let budget = Budget::new(&Policy::default());
    let mut writer = Cancel(&host.0);
    let mut output = Encoder::new(&host, &mut writer, &budget, VERSION).unwrap();
    let result = output.u8(42);
    host.0.store(false, Relaxed);
    assert!(matches!(
        output.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    assert_eq!(result, Err(SnapshotError::Fault(Fault::Cancelled)));
    Encoder::new(&host, &mut writer, &budget, VERSION)
        .unwrap()
        .finish()
        .unwrap();
}

/// A record boundary is a codec call even though it consumes no logical bytes.
#[test]
fn structure_cancellation_retires_the_stream() {
    struct Cancel<'a>(&'a AtomicBool, Fields);

    impl Writer for Cancel<'_> {
        type Error = Infallible;

        const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|writer, event| {
            if event == Structure::Begin("body") {
                writer.0.store(true, Relaxed);
            }
            Ok(())
        });

        fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
            self.1.write(atom)
        }
    }

    impl Reader for Cancel<'_> {
        type Error = Infallible;

        const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|reader, event| {
            if event == Structure::Field("byte", FieldKind::U8) {
                reader.0.store(false, Relaxed);
            }
            Ok(())
        });

        fn read(&mut self) -> Result<Option<Atom>, Infallible> {
            self.1.read()
        }
    }

    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let mut writer = Cancel(&host.0, Fields::default());
    let mut out = Encoder::new(&host, &mut writer, &budget, VERSION).unwrap();
    let result = out.begin("body");
    host.0.store(false, Relaxed);
    assert_eq!(result, Err(SnapshotError::Fault(Fault::Cancelled)));
    assert!(matches!(
        out.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));

    let mut tape = Fields::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.named_u8("byte", 42).unwrap();
    let saved = out.finish().unwrap();
    let mut reader = Cancel(&host.0, tape);
    let (mut input, _) = Decoder::new(&host, &mut reader, &saved, &policy, VERSION).unwrap();
    // A nested callback must not clear cancellation before the atom read.
    let result = input.fields(|fields| {
        host.0.store(true, Relaxed);
        fields.named_u8("byte")
    });
    host.0.store(false, Relaxed);
    assert_eq!(result, Err(SnapshotError::Fault(Fault::Cancelled)));
    assert!(matches!(
        input.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    assert_eq!(reader.1.read().unwrap(), Some(Atom::U8(42)));
}

/// Cancellation inside the codec hides the decoded field even from nested readers.
#[test]
fn reader_cancellation_retires_the_stream() {
    struct Cancel<'a>(&'a AtomicBool, Fields);
    impl Reader for Cancel<'_> {
        type Error = Infallible;

        fn read(&mut self) -> Result<Option<Atom>, Infallible> {
            let atom = self.1.read()?;
            if matches!(atom, Some(Atom::U8(_))) {
                self.0.store(true, Relaxed);
            }
            Ok(atom)
        }
    }

    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let mut output = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    output.u8(42).unwrap();
    let saved = output.finish().unwrap();

    let mut reader = Cancel(&host.0, tape.clone());
    let (mut input, _) = Decoder::new(&host, &mut reader, &saved, &policy, VERSION).unwrap();
    let mut exposed = false;
    let result = input.fields(|fields| {
        exposed = fields.u8().is_ok();
        host.0.store(false, Relaxed);
        Ok(())
    });
    assert!(matches!(
        input.finish(),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    assert_eq!(result, Err(SnapshotError::Fault(Fault::Cancelled)));
    assert!(!exposed);
    let (mut input, _) = Decoder::new(&host, &mut tape, &saved, &policy, VERSION).unwrap();
    assert_eq!(input.u8().unwrap(), 42);
    input.finish().unwrap();
}

/// Cancellation at either record boundary prevents publication and
/// cannot be cleared by a callback or by the next consumer.
#[test]
fn cancelled_record_cannot_complete_restore() {
    let host = TestHost::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    let mut tape = Fields::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, VERSION).unwrap();
    out.u8(37).unwrap();
    let checkpoint = out.finish().unwrap();

    for before in [false, true] {
        let mut source = tape.clone();
        let (mut input, mut receiver) =
            Decoder::new(&host, &mut source, &checkpoint, &policy, VERSION).unwrap();
        let mut entered = false;
        host.0.store(before, Relaxed);
        let result = input.fields(|fields| {
            entered = true;
            host.0.store(false, Relaxed);
            let byte = fields.u8()?;
            host.0.store(!before, Relaxed);
            Ok(byte)
        });
        host.0.store(false, Relaxed);
        let finish = input.finish_restore(&mut receiver).map(|_| ());
        assert_eq!(entered, !before);
        assert_eq!(
            result,
            Err(SnapshotError::Fault(Fault::Cancelled)),
            "{finish:?}"
        );
        assert_eq!(finish, Err(SnapshotError::Fault(Fault::Cancelled)));
        assert_eq!(source.0.len(), usize::from(before));
    }
    let (mut retry, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, VERSION).unwrap();
    assert_eq!(retry.fields(|fields| Ok(fields.u8()? == 37)), Ok(true));
    retry.finish().unwrap();
    assert_eq!(budget.used(Resource::Fuel), 0);
}
