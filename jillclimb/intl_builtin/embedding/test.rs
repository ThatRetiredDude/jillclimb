//! Unicode services exercised through the public compiler and execution API.

#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile};

/// One program can run in independent realms after dropping its input.
/// The boundary on the astral character uses its UTF-16 offset.
#[test]
fn unicode_in_isolated_realms() {
    let source = String::from(
        r"
        const input = 'A\u030a\u{10400}\ud800'.normalize();
        const segmenter = new Intl.Segmenter('en', {granularity: 'grapheme'});
        const pieces = segmenter.segment(input);
        const mid = pieces.containing(2);
        const iterator = pieces[Symbol.iterator]();
        const first = iterator.next();
        const second = iterator.next();
        const third = iterator.next();
        !first.done && first.value.segment === '\u00c5' &&
            second.value.index === 1 && mid.segment === '\u{10400}' &&
            mid.input === input && mid !== second.value &&
            third.value.segment === '\ud800' && iterator.next().done;
    ",
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Locale aliases and extensions follow the same rules for both guest
/// entry points, with deterministic English prefix lookup.
#[test]
fn canonical_lists() {
    let policy = Policy::default();
    let source = r"
        const requested = ['iw', 'HE', 'eng-us-u-NU-latn', 'en'];
        const all = Intl.getCanonicalLocales(requested);
        const found = Intl.Segmenter.supportedLocalesOf(requested, {localeMatcher: 'lookup'});
        all.length === 3 && all[0] === 'he' && all[1] === 'en-US-u-nu-latn' &&
            found.length === 2 && found[0] === all[1] && found[1] === 'en';
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Language and option errors reach the embedder as typed guest
/// exceptions, and the realm remains usable for the next evaluation.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        ("'text'.normalize('nfc')", ErrorKind::Range),
        ("Intl.Segmenter('en')", ErrorKind::Type),
        (
            "new Intl.Segmenter(['en','bad_tag'], null)",
            ErrorKind::Range,
        ),
        (
            "Intl.Segmenter.supportedLocalesOf('en', null)",
            ErrorKind::Type,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(exception)) = run(realm.execute(&program)) else {
            panic!("expected guest exception from {source}");
        };
        assert_eq!(realm.error_kind(exception).unwrap(), Some(kind));
    }
}
