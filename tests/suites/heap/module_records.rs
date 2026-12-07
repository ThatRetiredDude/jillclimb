//! Hand-authored module records exercise the snapshot codec before heap linking.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::io;

use jillclimb_heap::NamespaceTarget;
use jillclimb_heap_record::Record;
use jillclimb_host::Local;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, MigrationError, MigrationIssue, Reader, Section,
    SnapshotError, SnapshotOrigin, SnapshotRecordError, Writer, WriterLayout,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};
use jillclimb_value::Value;

const MODES: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

fn namespace(encoding: Encoding, flag: u8, target: u32) -> (Output, Checkpoint) {
    let budget = Budget::new(&Policy::permissive());
    let mut data = Output::new(encoding);
    let version = SnapshotOrigin::CURRENT.version().number();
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
/// Each field, including the optional value, costs one unit of restore work.
#[test]
fn export_initialization_and_cost() {
    for encoding in MODES {
        for policy in [Policy::default(), Policy::permissive()] {
            for initialized in [false, true] {
                let budget = Budget::new(&policy);
                let mut data = Output::new(encoding);
                let version = SnapshotOrigin::CURRENT.version().number();
                let mut out = Encoder::new(&Local, &mut data, &budget, version).unwrap();
                out.u8(16).unwrap();
                out.u32(137).unwrap();
                out.flag(initialized).unwrap();
                if initialized {
                    out.value(Value::Undefined).unwrap();
                }
                let saved = out.finish().unwrap();
                let cost = 4 + usize::from(initialized);
                for available in 0..=cost {
                    let mut ceiling = policy.clone();
                    ceiling.set(Resource::SnapshotWork, Limit::Finite(available));
                    let result = decode(data.input(), &saved, &ceiling);
                    if available < cost {
                        assert!(matches!(
                            result,
                            Err(SnapshotError::Fault(Fault::Exhausted(
                                Resource::SnapshotWork
                            )))
                        ));
                    } else {
                        let Record::Export { owner, value } = result.unwrap() else {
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
    }
}

/// A forged module tag in an older image must identify the writer and section
/// before reading its payload, including a namespace object's program.
#[test]
fn old_heap_rejects_module_tags_before_payload() {
    for encoding in MODES {
        let policy = Policy::permissive();
        let budget = Budget::new(&policy);
        for writer in [266, 1325] {
            let origin = SnapshotOrigin::historical(writer).unwrap();
            for tag in [16, 17, 55] {
                let mut data = Output::new(encoding);
                let mut out =
                    Encoder::new(&Local, &mut data, &budget, origin.version().number()).unwrap();
                if tag == 55 {
                    // The primary realm's non-extensible object with a null prototype.
                    out.u8(4).unwrap();
                    out.flag(false).unwrap();
                    out.flag(false).unwrap();
                }
                out.u8(tag).unwrap();
                out.u32(389).unwrap();
                let bytes = out.finish().unwrap().bytes();
                let saved = Checkpoint::from_historical_parts(
                    &Local,
                    &budget,
                    bytes,
                    origin,
                    WriterLayout::empty(),
                )
                .unwrap();
                let mut source = data.input();
                let (mut input, _) = Decoder::realm(&Local, &mut source, &saved, &policy).unwrap();
                assert!(matches!(
                    Record::read(&mut input),
                    Err(SnapshotError::Migration(MigrationError::Record {
                        section: Section::Heap, at, issue: MigrationIssue::WriterMismatch
                    })) if at == writer
                ));
                assert_eq!(source.read().unwrap(), Some(Atom::U32(389)));
            }
        }
    }
}

fn reexport(
    record: &Record,
    output: &mut Output,
    budget: &Budget,
) -> Result<Checkpoint, SnapshotError<TryReserveError, TryReserveError>> {
    let version = SnapshotOrigin::CURRENT.version().number();
    let mut out = Encoder::new(&Local, output, budget, version)?;
    record.write(&mut out)?;
    out.finish()
}

/// Stop before writing the first field that exceeds either quota. Retrying a
/// namespace alias, export cell or namespace object preserves its wire identity.
#[test]
fn module_record_export_limits_preserve_the_exact_prefix() {
    use Atom::{U8, U32};
    let version = U32(SnapshotOrigin::CURRENT.version().number());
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
                    boundaries.push((source.bytes().len(), bytes));
                    source.write(field).unwrap();
                    bytes += match field {
                        U8(_) => 1,
                        Atom::U16(_) => 2,
                        U32(_) => 4,
                        Atom::U64(_) => 8,
                    };
                }
                let mut exact = policy.clone();
                exact.set(Resource::SnapshotBytes, Limit::Finite(bytes));
                exact.set(Resource::SnapshotWork, Limit::Finite(fields.len()));
                let mut live = Budget::new(&exact);
                live.charge(&Local, Resource::Fuel, 9).unwrap();
                let saved = Checkpoint::from_trusted_parts(&Local, &live, bytes).unwrap();
                let record = decode(source.input(), &saved, &policy).unwrap();
                for (work, &(encoded, logical)) in boundaries.iter().enumerate() {
                    for (limit, amount) in [
                        (Resource::SnapshotWork, work),
                        (Resource::SnapshotBytes, logical),
                    ] {
                        let mut restricted = policy.clone();
                        restricted.set(limit, Limit::Finite(amount));
                        let mut output = Output::new(encoding);
                        let budget = Budget::new(&restricted);
                        assert!(matches!(
                            reexport(&record, &mut output, &budget),
                            Err(SnapshotError::Fault(Fault::Exhausted(resource))) if resource == limit
                        ));
                        assert_eq!(output.bytes(), &source.bytes()[..encoded]);
                    }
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
