//! Restore linked heap records and reject malformed fields before resuming.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::{io, thread};

use jillclimb::Atom::{U8, U32, U64};
use jillclimb::{
    Atom, CompileOptions, Policy, Realm, SnapshotError, SnapshotReader, SnapshotRecordError, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const SETUP: &str = include_str!("cases/setup.js");

const CHECK: &str = include_str!("cases/check.js");

const STORE_BEFORE: &str = include_str!("cases/store_before.js");

const STORE_AFTER: &str = include_str!("cases/store_after.js");

struct Stop<'a> {
    input: Input<'a>,
    skip: usize,
    field: Option<io::Result<Atom>>,
}

impl SnapshotReader for Stop<'_> {
    type Error = io::Error;

    fn read(&mut self) -> io::Result<Option<Atom>> {
        if self.skip == 0 {
            return self
                .field
                .take()
                .expect("read past invalid field")
                .map(Some);
        }
        self.skip -= 1;
        self.input.read()
    }
}

fn position(fields: &[Atom], width: usize, filter: impl Fn(&[Atom]) -> bool) -> usize {
    let mut positions = fields
        .windows(width)
        .enumerate()
        .filter(|(_, atoms)| filter(atoms));
    let (found, _) = positions.next().expect("missing record");
    assert!(positions.next().is_none(), "ambiguous record");
    found
}

/// The heap validators share a native stack with restore and the host codec.
/// Truncation must unwind cleanly before a retry resumes the same aliases.
#[test]
fn linked_restore() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                let options = CompileOptions::default();
                let setup = run(compile(&Local, SETUP, options, &policy)).unwrap();
                let check = run(compile(&Local, CHECK, options, &policy)).unwrap();
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    let realm = Realm::new(&Local, &policy);
                    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
                    let mut out = Output::new(encoding);
                    let checkpoint = realm.snapshot(&mut out).unwrap();
                    let (_, truncated) = out.bytes().split_last().unwrap();
                    assert!(matches!(
                        run(Realm::restore(
                            &Local,
                            &policy,
                            &checkpoint,
                            &mut Input::new(encoding, truncated)
                        )),
                        Err(SnapshotError::Codec(_))
                    ));
                    let restored = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut out.input(),
                    ))
                    .unwrap();
                    for current in [&realm, &restored] {
                        assert_eq!(run(current.execute(&check)).unwrap(), Value::Boolean(true));
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

fn localized_cursor(setup: &str, check: &str) {
    let policy = Policy::default();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(setup);
    let check = script(check);
    for policy in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut out = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let saved = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for current in [&realm, &saved] {
                assert_eq!(run(current.execute(&check)).unwrap(), Value::Boolean(true));
            }
        }
    }
}

/// Restore preserves the cursor alias captured by a coercion method.
/// Nested lookups advance it once and leave previously returned records independent.
#[test]
fn nested_segment_cursor() {
    localized_cursor(
        include_str!("cases/nested_segment_cursor.js"),
        include_str!("cases/nested_segment_cursor_2.js"),
    );
}

/// Greek sentence boundaries apply to lookahead, containing and the
/// reconstruction of a saved iterator at a locale-specific break.
#[test]
fn localized_sentence_cursor() {
    localized_cursor(
        include_str!("cases/localized_sentence_cursor.js"),
        include_str!("cases/localized_sentence_cursor_2.js"),
    );
}

/// Japanese word rules span ignored marks and supplementary characters.
/// The final iteration mark also joins a Latin letter under the default rules.
#[test]
fn japanese_word_cursor() {
    localized_cursor(
        include_str!("cases/japanese_word_cursor.js"),
        include_str!("cases/japanese_word_cursor_2.js"),
    );
}

/// An invalid accessor flag or iterator index stops decoding at that field.
/// A codec refusal remains distinguishable and a fresh restore preserves
/// the getter/setter order and both aliases of the iterator.
#[test]
fn accessor_and_iterator_fields() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let before = run(compile(&Local, STORE_BEFORE, options, &policy)).unwrap();
    let after = run(compile(&Local, STORE_AFTER, options, &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&before)).unwrap();
        let mut out = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut out).unwrap();
        let mut input = out.input();
        let mut fields = Vec::new();
        while let Some(atom) = input.read().unwrap() {
            fields.push(atom);
        }
        // Private accessor definition with a getter followed by a setter.
        let setter = position(&fields, 8, |record| {
            matches!(
                record,
                [U8(15), U32(_), U32(_), U8(4), U8(1), U32(_), U8(1), U32(_)]
            )
        }) + 6;
        // Live array value iterator at its second element.
        let index = position(&fields, 5, |kind| {
            matches!(kind, [U8(10), U8(1), U32(_), U64(1), U8(1)])
        }) + 3;
        for (skip, field) in [
            (setter, Ok(U8(2))),
            (index, Ok(U64(1 << 53))),
            (setter, Err(io::ErrorKind::Interrupted.into())),
        ] {
            let refused = field.is_err();
            let mut stop = Stop {
                input: out.input(),
                skip,
                field: Some(field),
            };
            let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut stop));
            assert!(stop.field.is_none());
            if refused {
                assert!(matches!(result, Err(SnapshotError::Codec(error))
                    if error.kind() == io::ErrorKind::Interrupted));
            } else if skip == setter {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Flag))
                ));
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
        }
        let resumed = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        for current in [&realm, &resumed] {
            assert_eq!(run(current.execute(&after)).unwrap(), Value::Boolean(true));
        }
    }
}
