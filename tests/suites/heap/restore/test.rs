//! Restore linked heap records and reject malformed fields before resuming.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::{io, thread};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::Atom::{U8, U32, U64};
use jillclimb_interpreter::{
    Atom, CompileOptions, Policy, Realm, SnapshotError, SnapshotReader, SnapshotRecordError, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const SETUP: &str = r#"
    const locale = new Intl.Locale('en-us');
    const words = new Intl.Segmenter('en', {granularity: 'grapheme'})
        .segment('a\u0308💡z')[Symbol.iterator]();
    const values = Iterator.concat([1, 2], [3]);
    const pairs = Iterator.zip([words, values]);
    const row = pairs.next().value;
    row[0].segment === 'a\u0308' && row[1] === 1;
"#;

const CHECK: &str = r#"
    const second = pairs.next().value;
    const last = pairs.next().value;
    locale.toString() === 'en-US' &&
        second[0].segment === '💡' && second[0].index === 2 && second[1] === 2 &&
        last[0].segment === 'z' && last[0].index === 4 && last[1] === 3 &&
        pairs.next().done && values.next().done && words.next().done;
"#;

const STORE_BEFORE: &str = r"
    let calls = '';
    class Store {
        #n = 0;
        get #slot() { calls += 'g'; return this.#n; }
        set #slot(n) { calls += 's'; this.#n = n; }
        get value() { return this.#slot; }
        set value(n) { this.#slot = n; }
    }
    const store = new Store();
    const iter = [3, 7].values();
    const alias = iter;
    store.value = iter.next().value;
";

const STORE_AFTER: &str = r"
    const saved = store.value;
    store.value = alias.next().value;
    saved === 3 && store.value === 7 && calls === 'sgsg' && iter.next().done;
";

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
        r"
        const cluster = '\ud83d\ude00\ufe0f';
        const input = '\r\n' + cluster + '\ud800';
        const parts = new Intl.Segmenter('en').segment(input);
        const cursor = parts[Symbol.iterator](), alias = cursor;
        const first = cursor.next().value;
        first.index = 99;
        let log = '';
        const index = {
            [Symbol.toPrimitive](hint) {
                log += hint;
                const inner = parts.containing({valueOf() {
                    log += alias.next().value.index;
                    return 3;
                }});
                return inner.segment === cluster && inner.index === 2 ? -0 : 3;
            }
        };
        first.segment === '\r\n' && first.input === input;
    ",
        r"
        const match = parts.containing(index);
        const tail = cursor.next(), done = alias.next();
        done.value = 2;
        const again = cursor.next();
        cursor === alias && log === 'number2' &&
            first.index === 99 && match !== first && match.index === 0 &&
            match.segment === first.segment && match.input === input &&
            !tail.done && tail.value.index === 5 && tail.value.segment === '\ud800' &&
            done.done && again.done && again !== done && again.value === undefined;
    ",
    );
}

/// Greek sentence boundaries apply to lookahead, containing and the
/// reconstruction of a saved iterator at a locale-specific break.
#[test]
fn localized_sentence_cursor() {
    localized_cursor(
        r"
        const s = new Intl.Segmenter('el-GR', {granularity:'sentence'});
        const input = 'Α. 1; α\u037e Ω.';
        const greek = s.segment(input), cursor = greek[Symbol.iterator]();
        const english = new Intl.Segmenter('en', {granularity:'sentence'});
        english.segment(input).containing(3).segment === input &&
            cursor.next().value.segment === 'Α. ' &&
            cursor.next().value.segment === '1; ';
    ",
        r"
        s.resolvedOptions().locale === 'el' &&
            greek.containing(7).index === 6 &&
            cursor.next().value.segment === 'α\u037e ' &&
            cursor.next().value.index === 9 && cursor.next().done;
    ",
    );
}

/// Japanese word rules span ignored marks and supplementary characters.
/// The final iteration mark also joins a Latin letter under the default rules.
#[test]
fn japanese_word_cursor() {
    localized_cursor(
        r"
        const options = {granularity:'word'};
        const s = new Intl.Segmenter('ja-JP', options);
        const kana = 'ひ\u3099\u{1b132}', han = '東\u2060\u{20000}〇〻々a';
        const input = kana + han + '\r\nカタ';
        const words = s.segment(input), cursor = words[Symbol.iterator]();
        const english = new Intl.Segmenter('en', options);
        Intl.Segmenter.supportedLocalesOf('ja-JP')[0] === 'ja-JP' &&
            english.segment(input).containing(3).index === 2 &&
            cursor.next().value.segment === kana;
    ",
        r"
        const item = cursor.next().value;
        s.resolvedOptions().locale === 'ja' && item.segment === han &&
            item.isWordLike && item.index === kana.length &&
            words.containing(7).index === item.index &&
            cursor.next().value.segment === '\r\n' &&
            cursor.next().value.segment === 'カタ' && cursor.next().done;
    ",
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
