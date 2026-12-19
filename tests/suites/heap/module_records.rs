//! Hand-authored module records exercise the snapshot codec before heap linking.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::io;

use jillclimb_heap::NamespaceTarget;
use jillclimb_host::Local;
use jillclimb_policy::{Budget, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, SNAPSHOT_VERSION, SnapshotError, SnapshotRecordError,
    Writer,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};
use jillclimb_value::Value;

const MODES: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

type Record = jillclimb_heap_record::Record<jillclimb_heap::PendingRequests>;

struct Prefix {
    output: Output,
    end: usize,
}

impl Writer for Prefix {
    type Error = io::Error;

    fn write(&mut self, atom: Atom) -> io::Result<()> {
        if self.output.bytes().len() == self.end {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.output.write(atom).map_err(io::Error::other)
    }
}

fn namespace(encoding: Encoding, flag: u8, target: u32) -> (Output, Checkpoint) {
    let budget = Budget::new(&Policy::permissive());
    let mut data = Output::new(encoding);
    let version = SNAPSHOT_VERSION;
    let mut out = Encoder::new(&Local, &mut data, &budget, version).unwrap();
    out.u8(17).unwrap();
    out.u32(261).unwrap();
    out.u32(517).unwrap();
    out.u8(flag).unwrap();
    out.u32(target).unwrap();
    let saved = out.finish().unwrap();
    (data, saved)
}

fn decode(
    mut source: Input<'_>,
    saved: &Checkpoint,
    policy: &Policy,
) -> Result<Record, SnapshotError<TryReserveError, io::Error>> {
    let (mut input, _) = Decoder::realm(&Local, &mut source, saved, policy)?;
    let record = Record::read(&mut input)?;
    input.finish()?;
    Ok(record)
}

/// A namespace alias and a live export cell with the same index remain distinct.
/// Invalid discriminants, null cell identifiers and truncated fields fail separately.
#[test]
fn namespace_target_roles_and_errors() {
    for encoding in MODES {
        let policy = Policy::permissive();
        for flag in [0, 1] {
            let (data, saved) = namespace(encoding, flag, 913);
            let Record::Namespace {
                owner,
                name,
                target,
            } = decode(data.input(), &saved, &policy).unwrap()
            else {
                panic!("expected a module namespace");
            };
            assert_eq!((owner.index(), name.index()), (261, 517));
            match target {
                NamespaceTarget::Cell(id) => assert_eq!((flag, id.index()), (0, 913)),
                NamespaceTarget::Namespace(id) => assert_eq!((flag, id.index()), (1, 913)),
            }
            let missing_byte = &data.bytes()[..data.bytes().len() - 1];
            assert!(matches!(
                decode(Input::new(encoding, missing_byte), &saved, &policy),
                Err(SnapshotError::Codec(e)) if e.kind() == io::ErrorKind::UnexpectedEof
            ));
        }
        let (data, saved) = namespace(encoding, 2, 0);
        assert!(matches!(
            decode(data.input(), &saved, &policy),
            Err(SnapshotError::Record(SnapshotRecordError::Flag))
        ));
        let (data, saved) = namespace(encoding, 0, 0);
        assert!(matches!(
            decode(data.input(), &saved, &policy),
            Err(SnapshotError::Invalid)
        ));
    }
}

/// The initialization flag distinguishes an uninitialized export from undefined.
/// The saved byte count includes the optional value only when present.
#[test]
fn export_initialization_and_size() {
    for encoding in MODES {
        for policy in [Policy::default(), Policy::permissive()] {
            for initialized in [false, true] {
                let budget = Budget::new(&policy);
                let mut data = Output::new(encoding);
                let version = SNAPSHOT_VERSION;
                let mut out = Encoder::new(&Local, &mut data, &budget, version).unwrap();
                out.u8(16).unwrap();
                out.u32(137).unwrap();
                out.flag(initialized).unwrap();
                if initialized {
                    out.value(Value::Undefined).unwrap();
                }
                let saved = out.finish().unwrap();
                assert_eq!(saved.bytes(), 10 + usize::from(initialized));
                let Record::Export { owner, value } =
                    decode(data.input(), &saved, &policy).unwrap()
                else {
                    panic!("expected an export cell");
                };
                assert_eq!(owner, 137);
                assert!(matches!(
                    (initialized, value),
                    (false, None) | (true, Some(Value::Undefined))
                ));
            }
        }
    }
}

fn reexport<W>(
    record: &Record,
    output: &mut W,
    budget: &Budget,
) -> Result<Checkpoint, SnapshotError<TryReserveError, W::Error>>
where
    W: Writer,
{
    let version = SNAPSHOT_VERSION;
    let mut out = Encoder::new(&Local, output, budget, version)?;
    record.write(&mut out)?;
    out.finish()
}

/// Propagate a codec refusal at each field boundary. Retrying a
/// namespace alias, export cell or namespace object preserves its wire identity.
#[test]
fn module_record_export_preserves_the_exact_prefix() {
    use Atom::{U8, U32};
    let version = U32(SNAPSHOT_VERSION);
    for fields in [
        [version, U8(17), U32(261), U32(517), U8(0), U32(913)],
        [version, U8(17), U32(261), U32(517), U8(1), U32(913)],
        [version, U8(4), U8(0), U8(0), U8(55), U32(913)],
    ] {
        for encoding in MODES {
            for policy in [Policy::default(), Policy::permissive()] {
                let mut source = Output::new(encoding);
                let mut bytes = 0;
                let mut boundaries = Vec::new();
                for field in fields {
                    boundaries.push(source.bytes().len());
                    source.write(field).unwrap();
                    bytes += match field {
                        U8(_) => 1,
                        Atom::U16(_) => 2,
                        U32(_) => 4,
                        Atom::U64(_) => 8,
                    };
                }
                let mut live = Budget::new(&policy);
                live.charge(&Local, Resource::Fuel, 9).unwrap();
                let saved = Checkpoint::from_trusted_parts(&Local, &live, bytes).unwrap();
                let record = decode(source.input(), &saved, &policy).unwrap();
                for end in boundaries {
                    let mut prefix = Prefix {
                        output: Output::new(encoding),
                        end,
                    };
                    assert!(matches!(
                        reexport(&record, &mut prefix, &live),
                        Err(SnapshotError::Codec(e)) if e.kind() == io::ErrorKind::WriteZero
                    ));
                    assert_eq!(prefix.output.bytes(), &source.bytes()[..end]);
                }
                let mut output = Output::new(encoding);
                let checkpoint = reexport(&record, &mut output, &live).unwrap();
                assert_eq!(checkpoint.bytes(), bytes);
                assert_eq!(checkpoint.budget().used(Resource::Fuel), 9);
                assert_eq!(output.bytes(), source.bytes());
            }
        }
    }
}
