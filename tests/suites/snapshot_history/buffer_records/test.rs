//! Hand-authored section and view controls, independent of complete writer fixtures.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::io;
use std::pin::pin;

use jillclimb_buffers::{BufferId, Buffers};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, BufferSlot, Checkpoint, Fault, Limit, Policy, Resource, SnapshotError,
    SnapshotOrigin, SnapshotReader, SnapshotWriter, Store, WriterLayout,
};
use jillclimb_snapshot::{
    Decoder, Encoder, LayoutError, MigrationError, MigrationIssue, Section, SnapshotAnchor,
};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_typed_array::{Buffer, BufferSchema, DataView, TypedArray};

const SLOT: usize = size_of::<BufferSlot<Vec<u8>>>();
const FIRST: BufferId = BufferId::new(0);

type Failure = SnapshotError<TryReserveError, io::Error>;

struct SectionData {
    output: Output,
    saved: Checkpoint,
}

impl SectionData {
    fn new(writer: u16, encoding: Encoding, width: usize, bytes: usize, body: &[Atom]) -> Self {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let mut output = Output::new(encoding);
        output.write(Atom::U32(origin.version().number())).unwrap();
        let mut size = 4;
        for &field in body {
            output.write(field).unwrap();
            size += match field {
                Atom::U8(_) => 1,
                Atom::U16(_) => 2,
                Atom::U32(_) => 4,
                Atom::U64(_) => 8,
            };
        }
        let mut budget = Budget::new(&Policy::permissive());
        budget.charge(&Local, Resource::Fuel, 123).unwrap();
        budget.charge(&Local, Resource::MemoryBytes, bytes).unwrap();
        let mut layout = WriterLayout::empty();
        layout.set(Store::Buffers, width);
        let saved =
            Checkpoint::from_historical_parts(&Local, &budget, size, origin, layout).unwrap();
        Self { output, saved }
    }

    fn restore(&self, policy: &Policy) -> Result<(Buffers<Local>, Budget), Failure> {
        let mut reader = self.output.input();
        let (mut input, mut budget) = Decoder::realm(&Local, &mut reader, &self.saved, policy)?;
        let response = run(pin!(Buffers::read_snapshot(
            &Local,
            &mut budget,
            &mut input
        )));
        let buffers =
            response.inspect_err(|_| assert_eq!(budget.used(Resource::MemoryBytes), 0))?;
        input.reconcile(&budget)?;
        input.finish()?;
        assert_eq!(budget.used(Resource::Fuel), 123);
        Ok((buffers, budget))
    }
}

fn record(tag: u8) -> [Atom; 5] {
    [
        Atom::U64(1),
        Atom::U8(tag),
        Atom::U64(1),
        Atom::U8(0),
        Atom::U8(255),
    ]
}

/// The same ordinal can identify several writers. Classify every known
/// buffer section without granting permission to restore a realm.
#[test]
fn buffer_generations_follow_authenticated_histories() {
    for writer in 250..543 {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        assert_eq!(
            BufferSchema::at(origin),
            Err(MigrationError::Record {
                section: Section::Buffers,
                at: writer,
                issue: MigrationIssue::Schema,
            })
        );
    }
    for (anchor, first, last, schema) in [
        (SnapshotAnchor::Original, 543, 1157, BufferSchema::Original),
        (SnapshotAnchor::Stack, 743, 746, BufferSchema::Original),
        (
            SnapshotAnchor::Original,
            1158,
            1325,
            BufferSchema::Immutable,
        ),
        (SnapshotAnchor::Realms, 1316, 1465, BufferSchema::Immutable),
        (
            SnapshotAnchor::Threaded,
            1326,
            1377,
            BufferSchema::Immutable,
        ),
        (
            SnapshotAnchor::Integrated,
            1326,
            1463,
            BufferSchema::Immutable,
        ),
        (
            SnapshotAnchor::Integrated,
            1605,
            1605,
            BufferSchema::Immutable,
        ),
    ] {
        for writer in first..=last {
            let origin = SnapshotOrigin::at(anchor, writer).unwrap();
            assert_eq!(BufferSchema::at(origin), Ok(schema), "{anchor:?} {writer}");
        }
    }
    assert_eq!(
        BufferSchema::at(SnapshotOrigin::CURRENT),
        Ok(BufferSchema::Immutable)
    );
}

/// Every admitted writer preserves the original kind, bytes and charges.
/// Test dissimilar historical element widths and both actual example codecs.
#[test]
fn admitted_generations_keep_their_bytes() {
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for writer in 543..=1325 {
            let width = if writer % 2 == 0 { SLOT - 8 } else { SLOT + 8 };
            for tag in [0, 1, 2, 3] {
                if tag == 3 && writer < 1158 {
                    continue;
                }
                let length = usize::from(tag != 2);
                let fields = record(tag);
                let data = SectionData::new(
                    writer,
                    encoding,
                    width,
                    width + length,
                    &fields[..4 + length],
                );
                let (buffers, budget) = data.restore(&Policy::default()).unwrap();
                assert_eq!(budget.used(Resource::MemoryBytes), SLOT + length);
                let (shape, bytes) = buffers.get(FIRST).unwrap();
                assert_eq!(shape.is_shared(), tag == 1);
                assert_eq!(shape.is_detached(), tag == 2);
                assert_eq!(shape.is_immutable(), tag == 3);
                assert_eq!(bytes, &[255][..length]);
                let mut latest = Output::new(encoding);
                let mut out = Encoder::new(
                    &Local,
                    &mut latest,
                    &budget,
                    SnapshotOrigin::CURRENT.version().number(),
                )
                .unwrap();
                buffers.write_snapshot(&mut out).unwrap();
                let saved = out.finish().unwrap();
                let restored = SectionData {
                    output: latest,
                    saved,
                };
                let (round_trip, _) = restored.restore(&Policy::default()).unwrap();
                assert_eq!(round_trip.get(FIRST).unwrap(), (shape, bytes));
            }
        }
    }
}

/// Neither pre-buffer writers nor old writers of the same root schema
/// can introduce a later kind. Failed reservations leave zero live memory.
#[test]
fn historical_writers_cannot_claim_later_tags() {
    for (writer, tag, issue) in [
        (395, 0, MigrationIssue::Schema),
        (542, 0, MigrationIssue::Schema),
        (543, 3, MigrationIssue::WriterMismatch),
        (1157, 3, MigrationIssue::WriterMismatch),
        (1158, 4, MigrationIssue::WriterMismatch),
        (1325, 4, MigrationIssue::WriterMismatch),
    ] {
        let data = SectionData::new(writer, Encoding::Fixed, SLOT, SLOT + 1, &record(tag));
        assert!(matches!(data.restore(&Policy::permissive()),
            Err(SnapshotError::Migration(MigrationError::Record { section:Section::Buffers, at, issue:got }))
                if at == writer && got == issue));
    }
    for (width, bytes, expected) in [
        (0, SLOT + 1, LayoutError::MissingWidth(Store::Buffers)),
        (SLOT, SLOT, LayoutError::SourceExtent),
        (SLOT, SLOT + 2, LayoutError::SourceExtent),
    ] {
        let data = SectionData::new(543, Encoding::Varint, width, bytes, &record(0));
        assert!(matches!(data.restore(&Policy::permissive()),
             Err(SnapshotError::Migration(MigrationError::Layout{ at:543, cause })) if cause==expected));
    }
}

/// Both generations use a V9 root. Crossing the immutable extension
/// consumes one extra unit without spending guest execution fuel.
#[test]
fn every_local_upgrade_is_metered() {
    for (writer, cost) in [(1157, 14), (1158, 13)] {
        let data = SectionData::new(writer, Encoding::Fixed, SLOT - 8, SLOT - 7, &record(0));
        for policy in [Policy::default(), Policy::permissive()] {
            for (quota, required) in [
                (Resource::SnapshotWork, cost),
                (Resource::MemoryBytes, SLOT + 1),
            ] {
                for limit in [0, required - 1, required, required + 1] {
                    let mut limited = policy.clone();
                    limited.set(quota, Limit::Finite(limit));
                    let result = data.restore(&limited);
                    if limit < required {
                        assert!(
                            matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r==quota)
                        );
                    } else {
                        assert_eq!(result.unwrap().0.get(FIRST).unwrap().1, &[255]);
                    }
                }
            }
        }
    }
}

/// Nested view layouts kept all twelve element tags. Forged element
/// kinds, misalignment, reversed ends and pre-V4 records stay invalid.
#[test]
fn historical_children_use_current_layout_checks() {
    let backing = Buffer::new(16, Some(32)).unwrap();
    for writer in [542, 543, 1157, 1158, 1325] {
        for tag in 0..=12 {
            let fields = [Atom::U8(tag), Atom::U64(8), Atom::U8(1), Atom::U64(16)];
            let data = SectionData::new(writer, Encoding::Varint, 0, 0, &fields);
            let mut reader = data.output.input();
            let (mut input, _) =
                Decoder::realm(&Local, &mut reader, &data.saved, &Policy::default()).unwrap();
            let result = TypedArray::read_snapshot(&mut input);
            if writer < 543 || tag == 12 {
                let issue = if writer < 543 {
                    MigrationIssue::Schema
                } else {
                    MigrationIssue::Malformed
                };
                assert!(matches!(result,
                    Err(SnapshotError::Migration(MigrationError::Record{ section:Section::Buffers, at, issue:got }))
                        if at==writer && got==issue));
            } else {
                let view = result.unwrap();
                assert!(view.valid_for(backing));
                assert_eq!(view.bounds(backing).unwrap(), 8..16);
                input.finish().unwrap();
            }
        }
    }
    for fields in [
        [Atom::U8(5), Atom::U64(1), Atom::U8(1), Atom::U64(4)],
        [Atom::U8(0), Atom::U64(4), Atom::U8(1), Atom::U64(1)],
    ] {
        let data = SectionData::new(543, Encoding::Fixed, 0, 0, &fields);
        let mut reader = data.output.input();
        let (mut input, _) =
            Decoder::realm(&Local, &mut reader, &data.saved, &Policy::default()).unwrap();
        assert!(matches!(
            TypedArray::read_snapshot(&mut input),
            Err(SnapshotError::Migration(MigrationError::Record {
                section: Section::Buffers,
                at: 543,
                issue: MigrationIssue::Malformed
            }))
        ));
    }
    let data = SectionData::new(543, Encoding::Fixed, 0, 0, &[Atom::U64(17), Atom::U8(0)]);
    let mut reader = data.output.input();
    let (mut input, _) =
        Decoder::realm(&Local, &mut reader, &data.saved, &Policy::default()).unwrap();
    let tracking = DataView::read_snapshot(&mut input).unwrap();
    assert!(tracking.valid_for(backing));
    assert!(!tracking.valid_for(Buffer::shared(16, Some(32)).unwrap()));
    input.finish().unwrap();
}

/// The first module writer retained the immutable buffer layout. The
/// first writer of that layout must reject an alias before the flag and
/// release storage for the local record already read.
#[test]
fn immutable_layout_rejects_external_aliases() {
    let module = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1605).unwrap();
    let original = SnapshotOrigin::historical(1158).unwrap();
    assert_eq!(BufferSchema::at(module), BufferSchema::at(original));
    let fields = [
        Atom::U64(2),
        Atom::U8(3),
        Atom::U64(1),
        Atom::U8(0),
        Atom::U8(255),
        Atom::U8(4),
        Atom::U8(1),
        Atom::U64(0),
    ];
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let data = SectionData::new(1158, encoding, SLOT, 2 * SLOT + 1, &fields);
        for policy in [Policy::default(), Policy::permissive()] {
            let mut reader = data.output.input();
            let (mut input, mut budget) =
                Decoder::realm(&Local, &mut reader, &data.saved, &policy).unwrap();
            let result = run(pin!(Buffers::read_snapshot(
                &Local,
                &mut budget,
                &mut input
            )));
            assert!(matches!(
                result,
                Err(SnapshotError::Migration(MigrationError::Record {
                    section: Section::Buffers,
                    at: 1158,
                    issue: MigrationIssue::WriterMismatch,
                }))
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::Fuel), 123);
            assert_eq!(reader.read().unwrap(), Some(Atom::U8(1)));
            assert_eq!(reader.read().unwrap(), Some(Atom::U64(0)));
            assert_eq!(reader.read().unwrap(), None);
        }
    }
}
