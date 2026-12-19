//! Section replay. Iterator links remain unresolved until heap validation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fmt, io, thread};

use jillclimb::{Budget, Fault, Host, Policy};
use jillclimb_host::Local;
use jillclimb_iterator_state::State;
use jillclimb_snapshot::Atom::{U8, U16, U32, U64};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SNAPSHOT_VERSION, SnapshotError,
    SnapshotRecordError, Writer,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const ENCODINGS: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

const RECORDS: &[(Kind, &[Atom])] = &[
    (Kind::Helper, &[U8(0)]),
    (
        Kind::Helper,
        &[
            U8(2),
            U32(5),
            U8(1),
            U32(7),
            U64(1.0f64.to_bits()),
            U8(5),
            U32(6),
            U32(27),
            U32(28),
        ],
    ),
    (
        Kind::Helper,
        &[
            U8(3),
            U32(5),
            U8(1),
            U32(7),
            U32(5),
            U8(2),
            U32(18),
            U8(1),
            U32(30),
        ],
    ),
    (Kind::Temporal, &[U8(0), U32(100_000_000), U64(0)]),
    (
        Kind::Temporal,
        &[
            U8(4),
            U32(u32::MAX),
            U64(86_399_999_999_999),
            U8(0),
            U8(2),
            U32(2),
            U16(358),
        ],
    ),
    (
        Kind::Temporal,
        &[U8(4), U32(0), U64(0), U8(15), U8(1), U16(1439)],
    ),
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
    checkpoint: jillclimb_snapshot::StoredCheckpoint,
    encoded: Output,
    encoding: Encoding,
    fields: &'a [Atom],
}

impl<'a> Image<'a> {
    fn new(kind: Kind, fields: &'a [Atom], encoding: Encoding) -> Self {
        let budget = Budget::new(&Policy::permissive());
        let mut encoded = Output::new(encoding);
        encoded.write(U32(SNAPSHOT_VERSION)).unwrap();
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
        let checkpoint = Checkpoint::from_trusted_parts(&Local, &budget, bytes).unwrap();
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
        let current = SNAPSHOT_VERSION;
        let mut exported = Output::new(self.encoding);
        let mut out = Encoder::new(&Local, &mut exported, live, current).unwrap();
        write(&mut out);
        let next = out.finish().unwrap();
        assert_eq!(next.bytes(), self.checkpoint.bytes());
        let mut input = exported.input();
        assert_eq!(input.read().unwrap(), Some(U32(current)));
        for &field in self.fields {
            assert_eq!(input.read().unwrap(), Some(field));
        }
        assert_eq!(input.read().unwrap(), None);
    }
}

/// Every calendar token round-trips. Invalid instants, times and zones fail.
#[test]
fn temporal_domains() {
    for encoding in ENCODINGS {
        for calendar in 0..=15 {
            Image::new(Kind::Temporal, &[U8(5), U32(17), U8(calendar)], encoding)
                .check(&Local, &Policy::default())
                .unwrap();
        }
        let zone = [U8(4), U32(0), U64(0), U8(1), U8(2), U32(u32::MAX)];
        assert!(matches!(
            Image::new(Kind::Temporal, &zone, encoding).check(&Local, &Policy::default()),
            Err(SnapshotError::Version)
        ));
        for fields in [
            &[U8(5), U32(17), U8(255)][..],
            &[U8(0), U32(100_000_000), U64(1)],
            &[U8(1), U32(100_000_001), U8(0)],
            &[U8(2), U64(86_400_000_000_000)],
            &[U8(3), U32(0), U64(u64::MAX)],
            &[U8(4), U32(0), U64(0), U8(0), U8(1), U16(1440)],
            &[U8(4), U32(0), U64(0), U8(0), U8(3)],
            &[U8(4), U32(0), U64(0), U8(0), U8(2), U32(2), U16(u16::MAX)],
            &[U8(255)],
        ] {
            assert!(matches!(
                Image::new(Kind::Temporal, fields, encoding).check(&Local, &Policy::default()),
                Err(SnapshotError::Invalid)
            ));
        }
    }
}

/// Helpers reject invalid states, counts, operation tags and flags.
#[test]
fn iterator_domains() {
    for encoding in ENCODINGS {
        for fields in [
            &[U8(4)][..],
            &[U8(1), U32(1), U8(0), U64(f64::NAN.to_bits()), U8(0)],
            &[U8(1), U32(1), U8(0), U64(0), U8(6)],
            &[U8(3), U32(1), U8(0), U32(0)],
            &[U8(3), U32(1), U8(0), U32(1), U8(3)],
        ] {
            assert!(matches!(
                Image::new(Kind::Helper, fields, encoding).check(&Local, &Policy::default()),
                Err(SnapshotError::Invalid)
            ));
        }
        let image = Image::new(Kind::Helper, &[U8(1), U32(2), U8(2)], encoding);
        assert!(matches!(
            image.check(&Local, &Policy::default()),
            Err(SnapshotError::Record(SnapshotRecordError::Flag))
        ));
    }
}

/// Helper and Temporal records must fit a small stack
/// with large inline host errors and distinguish missing and mistyped fields.
#[test]
fn fields_with_wide_errors() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let host = Control::<1024>::at(usize::MAX);
            for &(kind, fields) in RECORDS {
                for encoding in ENCODINGS {
                    for policy in [Policy::default(), Policy::permissive()] {
                        let check = |prefix: &[Atom]| {
                            Image::new(kind, prefix, encoding).check(&host, &policy)
                        };
                        let mut prefix = Vec::new();
                        for &field in fields {
                            assert!(matches!(check(&prefix), Err(SnapshotError::Incomplete)));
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
        for &(kind, fields) in RECORDS {
            let image = Image::new(kind, fields, encoding);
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

/// Each field and EOF can stop a cancelled decode before publication.
#[test]
fn cancel_nested_read() {
    for &(kind, fields) in RECORDS {
        let policy = Policy::default();
        let image = Image::new(kind, fields, Encoding::Fixed);
        let control = Control::<0>::at(usize::MAX);
        image.check(&control, &policy).unwrap();
        for stop in 0..control.calls.load(Ordering::Relaxed) {
            assert!(matches!(
                image.check(&Control::<0>::at(stop), &policy),
                Err(SnapshotError::Fault(Fault::Cancelled))
            ));
        }
    }
}
