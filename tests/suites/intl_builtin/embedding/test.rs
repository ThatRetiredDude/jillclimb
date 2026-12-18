//! Unicode services exercised through the public compiler and execution API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile, export_cache,
    import_cache,
};
use jillclimb_host::{Local, run};

/// One program can run in independent realms after dropping its input.
/// The boundary on the astral character uses its UTF-16 offset.
#[test]
fn unicode_in_isolated_realms() {
    let source = String::from(include_str!("cases/unicode_in_isolated_realms.js"));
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
    let source = include_str!("cases/canonical_lists.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Enumeration includes supported historical codes and omits unnamed codes.
/// Mutating a returned list cannot change later lists or formatting services.
#[test]
fn supported_currency_names() {
    let source = include_str!("cases/supported_currency_names.js");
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

/// A proxy's prototype trap precedes locale reads. A revoked new target
/// can provide an object but cannot supply the realm for a default prototype.
#[test]
fn segmenter_prototype() {
    let source = include_str!("cases/segmenter_prototype.js");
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

/// Language and option errors reach the embedder as typed guest
/// exceptions, and the realm remains usable for the next evaluation.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (include_str!("cases/option_errors.js"), ErrorKind::Range),
        (include_str!("cases/option_errors_2.js"), ErrorKind::Range),
        (include_str!("cases/option_errors_3.js"), ErrorKind::Type),
        (include_str!("cases/option_errors_4.js"), ErrorKind::Type),
        (include_str!("cases/option_errors_5.js"), ErrorKind::Range),
        (include_str!("cases/option_errors_6.js"), ErrorKind::Type),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(exception)) = run(realm.execute(&program)) else {
            panic!("expected guest exception from {source}");
        };
        assert_eq!(realm.error_kind(exception).unwrap(), Some(kind));
    }
}

/// Each inventory call returns a fresh ordinary array in code unit
/// order, independent of guest mutations to earlier results.
#[test]
fn supported_units() {
    let source = include_str!("cases/supported_units.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The canonical calendar inventory agrees with `Intl.DateTimeFormat` and Temporal.
/// Aliases are accepted on input and omitted from the returned list.
#[test]
fn calendar_inventory() {
    let source = include_str!("cases/calendar_inventory.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(16.0));
    }
}

/// Supported simple digit alphabets are ordered by code unit and do not
/// depend on the host locale or the selected resource preset.
#[test]
fn numbering_systems() {
    let source = include_str!("cases/numbering_systems.js");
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

/// Primary time zone identifiers include UTC and preserve country boundaries.
/// Link spellings such as US/Eastern are absent from this sorted inventory.
#[test]
fn primary_time_zones() {
    let source = include_str!("cases/primary_time_zones.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Enumerated Intl options use the exact post-coercion spelling. Collation
/// types instead undergo Unicode extension canonicalization.
#[test]
fn exact_option_names() {
    let source = include_str!("cases/exact_option_names.js");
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

/// Prefix selection retains the canonical supported profile. All locale
/// reads precede the option getters, including after the first match.
#[test]
fn segmenter_selection() {
    let source = include_str!("cases/segmenter_selection.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A suspended presence check can change a later element. An early locale
/// match cannot hide a subsequent thrown identity or run option getters.
#[test]
fn iterate_past_a_resumed_match() {
    let options = CompileOptions::default();
    let policy = Policy::default();
    let source = String::from(include_str!("cases/iterate_past_a_resumed_match.js"));
    let fresh = run(compile(&Local, &source, options, &policy)).unwrap();
    let cached = run(import_cache(
        &Local,
        &source,
        options,
        &policy,
        &mut export_cache(&fresh),
    ))
    .unwrap();
    drop(source);
    for program in [&fresh, &cached] {
        for preset in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &preset);
            assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
        }
    }
}

fn check_segmentation(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Hebrew letter pairs join across a double quote and ignored marks (WB7b/c).
/// CRLF stays together. A following Latin letter must not join the same way.
#[test]
fn hebrew_word_lookahead() {
    let source = include_str!("cases/hebrew_word_lookahead.js");
    check_segmentation(source);
}

/// Both CLDR Greek question marks terminate SB8 lookahead before a later
/// lowercase letter. End of input must also stop the search.
#[test]
fn greek_sentence_lookahead() {
    let source = include_str!("cases/greek_sentence_lookahead.js");
    check_segmentation(source);
}

/// Wrong object brands fail before coercing arguments. Successful segmentation
/// of a number retains the converted string as the input.
#[test]
fn segmenter_brands_before_coercion() {
    let source = include_str!("cases/segmenter_brands_before_coercion.js");
    check_segmentation(source);
}

/// Coercion can advance an independent iterator and then throw. Each
/// completed step publishes a fresh record and advances only its own cursor.
#[test]
fn nested_segment_iteration() {
    let source = include_str!("cases/nested_segment_iteration.js");
    check_segmentation(source);
}

/// Nested Intl calls keep their own coercion hint and destination.
/// Iterator operations and `resolvedOptions` ignore extra arguments.
#[test]
fn nested_intl_arguments() {
    let source = include_str!("cases/nested_intl_arguments.js");
    check_segmentation(source);
}

/// Symbols returned by a coercion hook or supplied directly produce a
/// catchable `TypeError`. A failed index conversion cannot advance an iterator.
#[test]
fn rejected_intl_arguments() {
    let source = include_str!("cases/rejected_intl_arguments.js");
    check_segmentation(source);
}
