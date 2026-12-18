//! Collation through the public compiler, evaluator and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Limit, Policy, Realm, Resource, Value, compile,
    export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Discard the source and compare in two isolated realms. Replacing the
/// constructor property cannot change the intrinsic used by localeCompare.
#[test]
fn isolated_comparators() {
    let source = String::from(include_str!("cases/isolated_comparators.js"));
    let code = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A supported option replaces a different locale keyword. Identical
/// and unsupported options preserve it. Search uses its own rules.
#[test]
fn specializations() {
    let policy = Policy::default();
    let source = include_str!("cases/specializations.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The collation inventory is a fresh, sorted array of canonical names.
/// Each advertised order is selectable without a matching locale keyword.
#[test]
fn supported_collations() {
    let policy = Policy::default();
    let source = include_str!("cases/supported_collations.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Each recognized language keeps its own default and search order.
/// The two traditional specializations have different contraction rules.
#[test]
fn latin_collators() {
    let source = include_str!("cases/latin_collators.js");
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

/// Contractions, expansions and script ordering follow the selected
/// specialization. Both languages inherit search without local overrides.
#[test]
fn lingala_and_sinhala() {
    let source = include_str!("cases/lingala_and_sinhala.js");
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

/// Arabic sort reorders the script and tailors letters, marks and
/// presentation forms. Compatibility and search remain distinct orders.
#[test]
fn arabic() {
    let source = include_str!("cases/arabic.js");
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

/// Korean sort compares Hanja by Hangul reading. Korean search includes
/// archaic Jamo and retains the root search expansions used in its resets.
#[test]
fn korean() {
    let source = include_str!("cases/korean.js");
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

/// Korean searchjl remains an explicit collation for sort usage.
/// Compound consonants and overlapping prefix rules survive locale resolution.
#[test]
fn korean_leading_consonants() {
    let source = include_str!("cases/korean_leading_consonants.js");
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

/// Chinese default and keyword orders share pinyin tone mappings.
/// Regional and script prefixes select stroke while search inherits root.
#[test]
fn chinese() {
    let source = include_str!("cases/chinese.js");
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

/// The shared radical order retains local script, kana and tone settings.
/// Japanese era symbols and Korean Hanja use their own Unihan expansions.
#[test]
fn unihan() {
    let source = include_str!("cases/unihan.js");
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

/// Japanese sort observes JIS order and the preceding kana. Search
/// inherits root rules and must not share the sort customization.
#[test]
fn japanese_collators() {
    let source = include_str!("cases/japanese_collators.js");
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

/// Static locale lists, specialization inventories and resolved options
/// agree. Unsupported options cannot replace a supported keyword.
#[test]
fn installed_locales() {
    let source = include_str!("cases/installed_locales.js");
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

/// Sort and search have separate defaults. Supported case keywords and
/// explicit options override them in both modes, including localeCompare.
#[test]
fn upper_first_locales() {
    let source = include_str!("cases/upper_first_locales.js");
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

/// Thai sort uses shifted punctuation by default. Search uses distinct
/// locale data, and an explicit boolean overrides either default.
#[test]
fn punctuation_defaults() {
    let source = include_str!("cases/punctuation_defaults.js");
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

/// Mixed-script decimal digits form one run. Equal strings must have
/// the same relative order even when a third shares an initial digit.
#[test]
fn numeric_prefix() {
    let source = include_str!("cases/numeric_prefix.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
        Value::Boolean(true)
    );
}

/// Convert the two operands before reading locales or options. Each getter
/// sees its original receiver and mutations are visible to subsequent reads.
#[test]
fn guest_effect_order() {
    let policy = Policy::default();
    let source = include_str!("cases/guest_effect_order.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Numeric ties stay stable when sort calls a bound comparator. An
/// exception during the first conversion leaves the second untouched.
#[test]
fn comparator_callbacks() {
    let policy = Policy::default();
    let source = include_str!("cases/comparator_callbacks.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Primitive option getters observe a single wrapper. The new target
/// controls the prototype independently of the constructor's internal slots.
#[test]
fn options_receiver() {
    let policy = Policy::default();
    let source = include_str!("cases/options_receiver.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A prototype trap can revoke the new target. A primitive result requires
/// a realm lookup and fails before options, while an object result succeeds.
#[test]
fn revoked_new_target() {
    let policy = Policy::default();
    let source = include_str!("cases/revoked_new_target.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Wrong brands, malformed options and abrupt conversions raise guest
/// errors. The complete locale list must be checked before any options.
#[test]
fn guest_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (include_str!("cases/guest_errors.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_2.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_3.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_4.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_5.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_6.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_7.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_8.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_9.js"), ErrorKind::Range),
        (include_str!("cases/guest_errors_10.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_11.js"), ErrorKind::Type),
        (include_str!("cases/guest_errors_12.js"), ErrorKind::Type),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let outcome = run(realm.execute(&program));
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("expected {kind:?} for {source}, observed {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
    }
}

/// Both encodings preserve comparator identity, settings and work charges.
/// A stricter restore can eliminate all remaining fuel.
#[test]
fn restored_comparator() {
    let policy = Policy::default();
    let before = run(compile(
        &Local,
        include_str!("cases/restored_comparator.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let after = run(compile(
        &Local,
        include_str!("cases/restored_comparator_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&before)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&after)).unwrap(), Value::Boolean(true));
        }
        let a = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let b = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            a.budget().used(Resource::Fuel),
            b.budget().used(Resource::Fuel)
        );
        let mut policy = Policy::permissive();
        policy.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(jillclimb_host::poll(restricted.execute(&after)).is_pending());
    }
}

/// A cache hit must charge the same work as a fresh compilation. Even
/// under the permissive preset, comparison fuel failures bypass guest catch.
#[test]
fn cached_comparison_fuel() {
    let policy = Policy::permissive();
    let options = CompileOptions::default();
    let source = String::from(include_str!("cases/cached_comparison_fuel.js"));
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
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&fresh)).unwrap(), Value::Boolean(true));
    let checkpoint = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    let used = checkpoint.budget().used(Resource::Fuel);
    for code in [&fresh, &cached] {
        for mut preset in [Policy::default(), Policy::permissive()] {
            preset.set(Resource::Fuel, Limit::Finite(used));
            let exact = Realm::new(&Local, &preset);
            assert_eq!(run(exact.execute(code)).unwrap(), Value::Boolean(true));
            // Exhaust within the comparison and at the final charged unit.
            for remaining in [used - 512, used - 1] {
                preset.set(Resource::Fuel, Limit::Finite(remaining));
                let short = Realm::new(&Local, &preset);
                assert!(jillclimb_host::poll(short.execute(code)).is_pending());
            }
        }
    }
}

/// Nested comparator calls from operand conversion use guest frames.
/// Increasing guest depth must not cause recursive native dispatch.
#[test]
fn native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = include_str!("cases/native_stack.js");
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}
