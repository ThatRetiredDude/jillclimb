//! Section replay. Iterator links remain unresolved until heap validation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fmt, io, thread};

use jillclimb_host::Local;
use jillclimb_interpreter::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_iterator_state::State;
use jillclimb_snapshot::Atom::{U8, U16, U32, U64};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, MigrationError, MigrationIssue, Reader, RecordStep,
    Section, SnapshotAnchor, SnapshotError, SnapshotOrigin, SnapshotRecordError, Writer,
    WriterLayout,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};
use jillclimb_snapshot_history::record_fields;

const ENCODINGS: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

const TEMPORAL: &[(u16, usize, &str)] = &[
    (736, 15, include_str!("history/736.txt")),
    (737, 17, include_str!("history/737.txt")),
    (740, 20, include_str!("history/740.txt")),
    (757, 31, include_str!("history/757.txt")),
];

const ITERATOR: &[(u16, usize, &str)] = &[
    (994, 10, include_str!("history/994.txt")),
    (1189, 16, include_str!("history/1189.txt")),
];

#[derive(Clone, Copy)]
enum Kind {
    Temporal,
    Helper,
}

struct Control<const N: usize> {
    calls: AtomicUsize,
    cancel: usize,
}

impl<const N: usize> Control<N> {
    fn at(cancel: usize) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            cancel,
        }
    }
}

impl<const N: usize> Host for Control<N> {
    type Error = Diagnostic<N>;

    fn cancelled(&self) -> bool {
        self.calls.fetch_add(1, Ordering::Relaxed) >= self.cancel
    }
}

// Exercise the actual monomorphized reader with an inline host error.
#[derive(Debug)]
struct Diagnostic<const N: usize> {
    _detail: [u8; N],
}

impl<const N: usize> fmt::Display for Diagnostic<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host error")
    }
}

impl<const N: usize> std::error::Error for Diagnostic<N> {}

struct Image<'a> {
    kind: Kind,
    checkpoint: Checkpoint,
    encoded: Output,
    encoding: Encoding,
    fields: &'a [Atom],
}

impl<'a> Image<'a> {
    fn new(kind: Kind, writer: u16, fields: &'a [Atom], encoding: Encoding) -> Self {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let budget = Budget::new(&Policy::permissive());
        let mut encoded = Output::new(encoding);
        encoded.write(U32(origin.version().number())).unwrap();
        let mut bytes = 4;
        for &field in fields {
            encoded.write(field).unwrap();
            bytes += match field {
                U8(_) => 1,
                U16(_) => 2,
                U32(_) => 4,
                U64(_) => 8,
            };
        }
        let checkpoint = Checkpoint::from_historical_parts(
            &Local,
            &budget,
            bytes,
            origin,
            WriterLayout::empty(),
        )
        .unwrap();
        Self {
            kind,
            checkpoint,
            encoded,
            encoding,
            fields,
        }
    }

    fn check<H>(&self, host: &H, policy: &Policy) -> Result<(), SnapshotError<H::Error, io::Error>>
    where
        H: Host,
    {
        let mut input = self.encoded.input();
        let (mut stream, live) = Decoder::realm(host, &mut input, &self.checkpoint, policy)?;
        match self.kind {
            Kind::Temporal => {
                let value = jillclimb_temporal_record::read(&mut stream)?;
                stream.finish()?;
                self.export(&live, |out| {
                    jillclimb_temporal_record::write(out, value).unwrap()
                });
            }
            Kind::Helper => {
                let value = State::read(&mut stream)?;
                stream.finish()?;
                self.export(&live, |out| value.write(out).unwrap());
            }
        }
        Ok(())
    }

    fn export(&self, live: &Budget, write: impl FnOnce(&mut Encoder<'_, Local, Output>)) {
        let current = SnapshotOrigin::CURRENT.version().number();
        let mut exported = Output::new(self.encoding);
        let mut out = Encoder::new(&Local, &mut exported, live, current).unwrap();
        write(&mut out);
        let next = out.finish().unwrap();
        assert_eq!(next.bytes(), self.checkpoint.bytes());
        assert_eq!(next.origin(), SnapshotOrigin::CURRENT);
        let mut input = exported.input();
        assert_eq!(input.read().unwrap(), Some(U32(current)));
        for &field in self.fields {
            assert_eq!(input.read().unwrap(), Some(field));
        }
        assert_eq!(input.read().unwrap(), None);
    }

    fn rejects(&self, at: u16, issue: MigrationIssue) {
        let section = match self.kind {
            Kind::Temporal => Section::Temporal,
            Kind::Helper => Section::IteratorHelper,
        };
        let result = self.check(&Local, &Policy::permissive()).unwrap_err();
        let SnapshotError::Migration(error) = result else {
            panic!("wrong cause {result:?}")
        };
        assert_eq!(error, MigrationError::Record { section, at, issue });
    }
}

/// Declarations use the complete writer key. An absent section reports
/// the mismatched ordinal without granting authority to restore a realm.
#[test]
fn qualified_record_steps() {
    use SnapshotAnchor::{Integrated, Original, Realms, Stack, Threaded};

    let current = SnapshotOrigin::CURRENT;
    assert!(
        jillclimb_temporal_record::writer_step(current)
            .unwrap()
            .is_none()
    );
    assert!(State::writer_step(current).unwrap().is_none());
    assert!(size_of::<Option<RecordStep>>() <= 4);
    for (anchor, writers, temporal, helper) in [
        (Original, 250..=735, None, None),
        (Original, 736..=736, Some(736), None),
        (Original, 737..=739, Some(737), None),
        (Original, 740..=756, Some(740), None),
        (Original, 757..=993, Some(757), None),
        (Original, 994..=1188, Some(757), Some(994)),
        (Original, 1189..=1325, Some(757), Some(1189)),
        (Stack, 743..=746, Some(740), None),
        (Realms, 1316..=1465, Some(757), Some(1189)),
        (Threaded, 1326..=1377, Some(757), Some(1189)),
        (Integrated, 1326..=1463, Some(757), Some(1189)),
    ] {
        for at in writers {
            let origin = SnapshotOrigin::at(anchor, at).unwrap();
            for (section, declared, expected) in [
                (
                    Section::Temporal,
                    jillclimb_temporal_record::writer_step(origin),
                    temporal,
                ),
                (Section::IteratorHelper, State::writer_step(origin), helper),
            ] {
                assert_eq!(
                    declared.map(|step| step.unwrap().first()),
                    expected.ok_or(MigrationError::Record {
                        section,
                        at,
                        issue: MigrationIssue::WriterMismatch,
                    }),
                    "{anchor:?} {at} {section:?}"
                );
            }
        }
    }
}

/// Every observed writer and retained calendar re-exports the ISO reference
/// day. No later calendar identity can be smuggled into an earlier checkpoint.
#[test]
fn calendar_identity() {
    for encoding in ENCODINGS {
        for writer in 736..=1325 {
            let (at, last) = match writer {
                736 => (736, 1),
                737..=739 => (737, 1),
                740..=756 => (740, 4),
                _ => (757, 15),
            };
            for calendar in 0..=15 {
                let record = [U8(5), U32(17), U8(calendar)];
                let image = Image::new(Kind::Temporal, writer, &record, encoding);
                if calendar > last {
                    image.rejects(at, MigrationIssue::WriterMismatch);
                } else {
                    image.check(&Local, &Policy::default()).unwrap();
                }
            }
        }
    }
}

/// The discriminator cannot authorize a named zone or table. Old and
/// modern records must obey the same instant and time bounds.
#[test]
fn temporal_domains() {
    for encoding in ENCODINGS {
        let reject = |writer, fields: &[Atom], at, issue| {
            Image::new(Kind::Temporal, writer, fields, encoding).rejects(at, issue)
        };
        reject(735, &[], 735, MigrationIssue::WriterMismatch);
        let named = [U8(4), U32(0), U64(0), U8(1), U8(2)];
        reject(736, &named, 736, MigrationIssue::WriterMismatch);
        reject(
            739,
            &[&named[..], &[U32(2)]].concat(),
            737,
            MigrationIssue::DataVersion,
        );
        reject(
            757,
            &[&named[..], &[U32(1), U16(u16::MAX)]].concat(),
            757,
            MigrationIssue::Malformed,
        );
        for fields in [
            &[U8(5), U32(17), U8(255)][..],
            &[U8(0), U32(100_000_000), U64(1)],
            &[U8(1), U32(100_000_001), U8(0)],
            &[U8(2), U64(86_400_000_000_000)],
            &[U8(3), U32(0), U64(u64::MAX)],
            &[U8(4), U32(0), U64(0), U8(0), U8(1), U16(1440)],
            &[U8(4), U32(0), U64(0), U8(0), U8(3)],
            &[U8(255)],
        ] {
            reject(756, fields, 740, MigrationIssue::Malformed);
        }
    }
}

/// Completion, resumable cursors and windows retain their original references.
/// A buffered state is impossible before its first writer.
#[test]
fn iterator_domains() {
    let cursor = [
        U8(2),
        U32(19),
        U8(1),
        U32(7),
        U64(9_f64.to_bits()),
        U8(2),
        U32(5),
    ];
    let window = [U8(3), U32(19), U8(1), U32(7), U32(3), U8(2), U32(27), U8(0)];
    for encoding in ENCODINGS {
        Image::new(Kind::Helper, 993, &[], encoding).rejects(993, MigrationIssue::WriterMismatch);
        for writer in 994..=1325 {
            let image = Image::new(Kind::Helper, writer, &cursor, encoding);
            image.check(&Local, &Policy::default()).unwrap();
            let image = Image::new(Kind::Helper, writer, &window, encoding);
            if writer < 1189 {
                image.rejects(994, MigrationIssue::WriterMismatch);
            } else {
                image.check(&Local, &Policy::default()).unwrap();
            }
        }
        for (writer, fields) in [
            (994, &[U8(4)][..]),
            (994, &[U8(1), U32(1), U8(0), U64(f64::NAN.to_bits()), U8(0)]),
            (994, &[U8(1), U32(1), U8(0), U64(0), U8(6)]),
            (1189, &[U8(3), U32(1), U8(0), U32(0)]),
            (1189, &[U8(3), U32(1), U8(0), U32(1), U8(3)]),
            (1189, &[U8(255)]),
        ] {
            Image::new(Kind::Helper, writer, fields, encoding)
                .rejects(writer, MigrationIssue::Malformed);
        }
        let image = Image::new(Kind::Helper, 1188, &[U8(1), U32(2), U8(2)], encoding);
        assert!(matches!(
            image.check(&Local, &Policy::default()),
            Err(SnapshotError::Record(SnapshotRecordError::Flag))
        ));
    }
}

/// Every historical helper and Temporal layout must fit a small stack
/// with large inline host errors and distinguish missing and mistyped fields.
#[test]
fn fields_with_wide_errors() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let host = Control::<1024>::at(usize::MAX);
            for (kind, versions) in [(Kind::Helper, ITERATOR), (Kind::Temporal, TEMPORAL)] {
                for &(writer, _, fixtures) in versions {
                    for fields in fixtures.lines().map(record_fields) {
                        for encoding in ENCODINGS {
                            for policy in [Policy::default(), Policy::permissive()] {
                                let check = |prefix: &[Atom]| {
                                    Image::new(kind, writer, prefix, encoding).check(&host, &policy)
                                };
                                let mut prefix = Vec::new();
                                for &field in &fields {
                                    assert!(matches!(
                                        check(&prefix),
                                        Err(SnapshotError::Incomplete)
                                    ));
                                    prefix.push(if matches!(field, U16(_)) {
                                        U8(0)
                                    } else {
                                        U16(0)
                                    });
                                    assert!(matches!(
                                        check(&prefix),
                                        Err(SnapshotError::Record(SnapshotRecordError::FieldType))
                                    ));
                                    *prefix.last_mut().unwrap() = field;
                                }
                                check(&prefix).unwrap();
                            }
                        }
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A partially encoded operand must return the original codec error even
/// deep in a record. Reopening the intact image must still succeed.
#[test]
fn partial_field_preserves_codec_error() {
    let host = Control::<1024>::at(usize::MAX);
    let policy = Policy::default();
    for encoding in ENCODINGS {
        for (kind, versions) in [(Kind::Helper, ITERATOR), (Kind::Temporal, TEMPORAL)] {
            for &(writer, _, fixtures) in versions {
                for fields in fixtures.lines().map(record_fields) {
                    let image = Image::new(kind, writer, &fields, encoding);
                    let (_, partial) = image.encoded.bytes().split_last().unwrap();
                    let mut reader = Input::new(encoding, partial);
                    let (mut stream, _) =
                        Decoder::realm(&host, &mut reader, &image.checkpoint, &policy).unwrap();
                    let error = match kind {
                        Kind::Helper => State::read(&mut stream).unwrap_err(),
                        Kind::Temporal => jillclimb_temporal_record::read(&mut stream).unwrap_err(),
                    };
                    assert!(
                        matches!(error, SnapshotError::Codec(error) if error.kind() == io::ErrorKind::UnexpectedEof)
                    );
                    image.check(&host, &policy).unwrap();
                }
            }
        }
    }
}

/// Each adjacent upgrade costs one unit in addition to the header and
/// fields. Every interruption, including the final poll, permits a retry.
#[test]
fn metered_upgrades() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(check_metering)
        .unwrap()
        .join()
        .unwrap();
}

fn check_metering() {
    let date = [U8(4), U32(0), U64(1), U8(0), U8(0)];
    let helper = [U8(1), U32(2), U8(0), U64(1_f64.to_bits()), U8(0)];
    for encoding in ENCODINGS {
        for (kind, writer, fields, edges) in [
            (Kind::Temporal, 736, &date, 3),
            (Kind::Temporal, 737, &date, 2),
            (Kind::Temporal, 740, &date, 1),
            (Kind::Temporal, 757, &date, 0),
            (Kind::Helper, 994, &helper, 1),
            (Kind::Helper, 1189, &helper, 0),
        ] {
            let image = Image::new(kind, writer, fields, encoding);
            let mut cost = fields.len() + 1 + edges;
            let mut header = image.checkpoint.origin().version();
            while let Some(next) = header.next() {
                cost += 1;
                header = next;
            }
            for mut policy in [Policy::default(), Policy::permissive()] {
                for limit in [0, cost - 1] {
                    policy.set(Resource::SnapshotWork, Limit::Finite(limit));
                    assert!(matches!(
                        image.check(&Local, &policy),
                        Err(SnapshotError::Fault(Fault::Exhausted(
                            Resource::SnapshotWork
                        )))
                    ));
                }
                policy.set(Resource::SnapshotWork, Limit::Finite(cost));
                let probe = Control::<96>::at(usize::MAX);
                image.check(&probe, &policy).unwrap();
                for at in 0..probe.calls.load(Ordering::Relaxed) {
                    assert!(matches!(
                        image.check(&Control::<96>::at(at), &policy),
                        Err(SnapshotError::Fault(Fault::Cancelled))
                    ));
                    image.check(&Local, &policy).unwrap();
                }
            }
        }
    }
}

/// Actual writers must retain every prior field sequence at each adjacent
/// widening. New sequences must fail on the preceding writer. Re-export
/// from every first writer and both encodings uses the current schema.
#[test]
fn historical_records() {
    for (kind, versions) in [(Kind::Temporal, TEMPORAL), (Kind::Helper, ITERATOR)] {
        let mut previous = BTreeSet::new();
        let mut prior = None;
        for &(writer, count, records) in versions {
            let current: BTreeSet<_> = records.lines().collect();
            assert_eq!(records.lines().count(), count);
            assert_eq!(current.len(), count);
            assert!(previous.is_subset(&current));
            for line in records.lines() {
                let fields = record_fields(line);
                for encoding in ENCODINGS {
                    Image::new(kind, writer, &fields, encoding)
                        .check(&Local, &Policy::default())
                        .unwrap();
                    if let Some(step) = prior
                        && !previous.contains(line)
                    {
                        Image::new(kind, writer - 1, &fields, encoding)
                            .rejects(step, MigrationIssue::WriterMismatch);
                    }
                }
            }
            prior = Some(writer);
            previous = current;
        }
    }
}
