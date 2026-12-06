//! Resume linked iterators and locale data on a bounded native stack.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, SnapshotError, Value, compile};
use snapshot_examples::{Encoding, Input, Output};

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
