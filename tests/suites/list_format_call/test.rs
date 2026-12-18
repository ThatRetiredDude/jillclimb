//! List constructors and iteration through the public async API.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Text and parts preserve UTF-16 elements, including empty strings.
/// The original iterable, property order and fresh record identities survive.
#[test]
fn list_elements() {
    check(include_str!("cases/list_elements.js"));
}

/// Locale accessors and conversions precede the ordered option reads.
/// The constructor honors its alternate target and the prototype fallback.
#[test]
fn construction_order() {
    check(include_str!("cases/construction_order.js"));
}

/// Selection survives later mutations and retains no extension keys.
/// The static method preserves canonical request spellings and order.
#[test]
fn locale_selection() {
    check(include_str!("cases/locale_selection.js"));
}

/// Adjacent placeholders produce separate element records, including
/// empty strings and unpaired surrogates, without any literal part.
#[test]
fn adjacent_elements() {
    check(include_str!("cases/adjacent_elements.js"));
}

/// The final Spanish element controls only a pair or end literal.
/// Text and parts use the same context after iteration finishes.
#[test]
fn spanish_joiners() {
    check(include_str!("cases/spanish_joiners.js"));
}

/// An object from a prototype trap survives revocation. A primitive
/// requires the original target's realm even through bound functions.
#[test]
fn revoked_constructor_target() {
    check(include_str!("cases/revoked_constructor_target.js"));
}

/// Brand, syntax and option errors precede later observable reads.
/// Conversion to undefined is distinct from an absent option.
#[test]
fn error_precedence() {
    check(include_str!("cases/error_precedence.js"));
}

/// Iterator errors propagate directly. A non-string element closes once,
/// without coercing it, and preserves the original type error over cleanup.
#[test]
fn close_and_throw() {
    check(include_str!("cases/close_and_throw.js"));
}

/// Calls to next can nest hundreds of formatter frames on a small native
/// stack. An active frame limit remains terminal inside a guest catch.
#[test]
fn nested_lists() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = include_str!("cases/nested_lists.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(30));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Reusable code observes the same format, aliases and budget after
/// restoring a formatter and its results through both example encodings.
#[test]
fn restore_and_reuse() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        include_str!("cases/restore_and_reuse.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        include_str!("cases/restore_and_reuse_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = original.snapshot(&mut saved).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut saved.input(),
        ))
        .unwrap();
        let mut images = Vec::new();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            let mut after = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut after).unwrap();
            images.push((after, checkpoint));
        }
        assert_eq!(images[0].0.bytes(), images[1].0.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                images[0].1.budget().used(resource),
                images[1].1.budget().used(resource)
            );
        }
    }
}
