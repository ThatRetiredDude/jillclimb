//! Values observed through the embedding API, with no access to VM internals.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    BigIntId, CompileOptions, ErrorKind, ExecutionError, Fault, Policy, Pristine, Realm, Value,
    ValueHandle, compile,
};
use jillclimb_host::{Local, run};

/// Decoded literals survive discarding the source, and their handles refer
/// only to the executing realm's canonical integer store.
#[test]
fn compile_once_intern_per_realm() {
    let policy = Policy::default();
    let source = String::from(include_str!(
        "bigint_cases/compile_once_intern_per_realm.js"
    ));
    let options = CompileOptions::default();
    let program = run(compile(&Local, &source, options, &policy)).unwrap();
    drop(source);
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    let first = Realm::from_template(&Local, &policy, &pristine);
    let second = Realm::from_template(&Local, &policy, &pristine);
    let ValueHandle::BigInt(id) = run(first.execute_value(&program)).unwrap() else {
        panic!("expected a BigInt");
    };
    assert!(matches!(
        second.with_bigint(id, |_, _| ()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let other = run(compile(
        &Local,
        include_str!("bigint_cases/compile_once_intern_per_realm_2.js"),
        options,
        &policy,
    ))
    .unwrap();
    let previous = run(second.execute(&other)).unwrap();
    for realm in [&first, &second] {
        let ValueHandle::BigInt(value) = run(realm.execute_value(&program)).unwrap() else {
            panic!("expected a BigInt");
        };
        realm
            .with_bigint(value, |negative, words| {
                assert!(!negative);
                assert_eq!(words, [0xabcd_1234, 0, u32::MAX, 1]);
                assert!(matches!(
                    run(realm.execute(&other)),
                    Err(ExecutionError::Busy)
                ));
            })
            .unwrap();
        assert_eq!(
            run(realm.execute_value(&program)).unwrap(),
            ValueHandle::BigInt(value)
        );
    }
    assert_eq!(run(second.execute(&other)).unwrap(), previous);
    assert_eq!(
        run(first.execute_value(&program)).unwrap(),
        ValueHandle::BigInt(id)
    );
}

/// Equal integers with different literal spellings compare strictly equal.
/// Only zero is falsy, regardless of its source radix or leading zeroes.
#[test]
fn canonical_literals_drive_branches() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("bigint_cases/canonical_literals_drive_branches.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_2.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_3.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_4.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_5.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_6.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_7.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_8.js"),
        include_str!("bigint_cases/canonical_literals_drive_branches_9.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Only the executing realm assigns identities and fuel. Import checks
/// magnitude structure, but an otherwise valid replacement is still code
/// the embedder must authenticate independently.
#[test]
fn cache_integer_ranges_and_provenance() {
    use jillclimb::bytecode::{BytecodeError, Constant};
    use jillclimb::{
        CacheError, CacheReader, CacheRecord, Limit, Resource, export_cache, import_cache,
    };

    #[derive(Clone, Copy)]
    enum Edit {
        Offset,
        Count,
        LeadingZero,
        Replace,
    }
    struct Changed<R>(R, Edit);
    impl<R> CacheReader for Changed<R>
    where
        R: CacheReader,
    {
        type Error = R::Error;

        fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
            let mut record = self.0.next_record()?;
            match (&mut record, self.1) {
                (Some(CacheRecord::Constant(Constant::BigInt(limbs))), Edit::Offset) => {
                    limbs.start = u32::MAX
                }
                (Some(CacheRecord::Constant(Constant::BigInt(limbs))), Edit::Count) => {
                    limbs.len = u32::MAX
                }
                (Some(CacheRecord::Unit(unit)), Edit::LeadingZero) => *unit = 0,
                (Some(CacheRecord::Constant(Constant::BigInt(limbs))), Edit::Replace) => {
                    limbs.len = 0
                }
                _ => {}
            }
            Ok(record)
        }
    }

    let source = String::from(include_str!(
        "bigint_cases/cache_integer_ranges_and_provenance.js"
    ));
    let options = CompileOptions::default();
    let default = Policy::default();
    let trusted = Policy::permissive();
    let fresh = run(compile(&Local, &source, options, &default)).unwrap();
    drop(source);
    let expected = fresh.source().unwrap();
    let loaded = run(import_cache(
        &Local,
        expected,
        options,
        &trusted,
        &mut export_cache(&fresh),
    ))
    .unwrap();
    for limits in [&default, &trusted] {
        for edit in [Edit::Offset, Edit::Count, Edit::LeadingZero] {
            let reader = &mut Changed(export_cache(&fresh), edit);
            let error = run(import_cache(&Local, expected, options, limits, reader))
                .err()
                .unwrap();
            assert_eq!(
                error,
                CacheError::Fault(Fault::Bytecode(BytecodeError::Constant))
            );
            assert_eq!(error.to_string(), "invalid bytecode constant");
        }
        let realm = Realm::new(&Local, limits);
        let ValueHandle::BigInt(id) = run(realm.execute_value(&loaded)).unwrap() else {
            panic!("expected exact integer")
        };
        realm
            .with_bigint(id, |negative, limbs| {
                assert!(!negative);
                assert_eq!(limbs, [0x00ff_00aa, 0, 1]);
            })
            .unwrap();
        assert_eq!(
            run(realm.execute_value(&fresh)).unwrap(),
            ValueHandle::BigInt(id)
        );
        let reader = &mut Changed(export_cache(&fresh), Edit::Replace);
        let other = run(import_cache(&Local, expected, options, limits, reader)).unwrap();
        assert_eq!(
            run(realm.execute(&other)).unwrap(),
            Value::BigInt(BigIntId::new(0))
        );
    }
    let mut restricted = trusted;
    restricted.set(Resource::Fuel, Limit::Finite(0));
    for program in [&fresh, &loaded] {
        let realm = Realm::new(&Local, &restricted);
        assert!(jillclimb_host::poll(realm.execute(program)).is_pending());
    }
}

/// Even ignored arguments and unused receivers must refer to existing
/// integers before a call that could grow the table is admitted.
#[test]
fn host_call_checks_integer_handles() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("bigint_cases/read_bigint.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Some(function) = run(realm.execute_object(&program)).unwrap() else {
        panic!("missing BigInt constructor");
    };
    let peer = Realm::new(&Local, &policy);
    let foreign = run(compile(
        &Local,
        include_str!("bigint_cases/host_call_checks_integer_handles.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let invalid = run(peer.execute_value(&foreign)).unwrap();
    let input = ValueHandle::Number(-3.0);
    for (receiver, args) in [
        (invalid, &[input][..]),
        (ValueHandle::Undefined, &[input, invalid][..]),
    ] {
        assert!(matches!(
            run(realm.call(function, receiver, args)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    let value = run(realm.call(function, ValueHandle::Undefined, &[input])).unwrap();
    let ValueHandle::BigInt(id) = value else {
        panic!("missing integer")
    };
    realm
        .with_bigint(id, |sign, words| {
            assert!(sign);
            assert_eq!(words, [3]);
        })
        .unwrap();
    assert_eq!(run(realm.call(function, value, &[value])).unwrap(), value);
}

/// Native conversions may call guest functions in the same realm, in
/// specification order. Guest failures retain the error type or thrown value.
#[test]
fn builtin_calls_and_conversion_hooks() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_2.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_3.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_4.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_5.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_6.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_7.js"),
        include_str!("bigint_cases/builtin_calls_and_conversion_hooks_8.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|err| panic!("{source} failed compilation: {err}"));
        let result =
            run(realm.execute(&program)).unwrap_or_else(|err| panic!("{source} failed: {err}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
    for (source, kind) in [
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_9.js"),
            ErrorKind::Syntax,
        ),
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_10.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_11.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_12.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_13.js"),
            ErrorKind::Syntax,
        ),
        (
            include_str!("bigint_cases/builtin_calls_and_conversion_hooks_14.js"),
            ErrorKind::Range,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
            panic!("{source} did not throw");
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(kind), "{source}");
    }
}

/// Arithmetic and comparisons keep the full signed precision, including
/// mixed binary64 comparisons and UTF-16 concatenation.
#[test]
fn integer_operators() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        include_str!("bigint_cases/integer_operators.js"),
        include_str!("bigint_cases/integer_operators_2.js"),
        include_str!("bigint_cases/integer_operators_3.js"),
        include_str!("bigint_cases/integer_operators_4.js"),
        include_str!("bigint_cases/integer_operators_5.js"),
        include_str!("bigint_cases/integer_operators_6.js"),
        include_str!("bigint_cases/integer_operators_7.js"),
        include_str!("bigint_cases/integer_operators_8.js"),
        include_str!("bigint_cases/integer_operators_9.js"),
        include_str!("bigint_cases/integer_operators_10.js"),
        include_str!("bigint_cases/integer_operators_11.js"),
        include_str!("bigint_cases/integer_operators_12.js"),
        include_str!("bigint_cases/integer_operators_13.js"),
        include_str!("bigint_cases/integer_operators_14.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|err| panic!("cannot compile {source} ({err})"));
        let result = run(realm.execute(&program))
            .unwrap_or_else(|err| panic!("cannot execute {source} ({err})"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
    for (source, kind) in [
        (
            include_str!("bigint_cases/integer_operators_15.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("bigint_cases/integer_operators_16.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("bigint_cases/integer_operators_17.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("bigint_cases/integer_operators_18.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("bigint_cases/integer_operators_19.js"),
            ErrorKind::Range,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
            panic!("{source} did not throw");
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(kind), "{source}");
    }
}

/// A cascade of coercions uses metered continuation and guest frames.
/// The frame limit is uncatchable and the native stack stays bounded.
#[test]
fn nested_operand_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("bigint_cases/nested_operand_frames.js");
            let options = CompileOptions::default();
            let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
            let mut limited = Policy::permissive();
            limited.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(1040));
            for policy in [&Policy::default(), &limited] {
                let realm = Realm::new(&Local, policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(
                        jillclimb::Resource::Frames
                    )))
                ));
            }
            limited.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(1041));
            for policy in [&limited, &Policy::permissive()] {
                let realm = Realm::new(&Local, policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Template substitution prefers the string hint, accepts arbitrary
/// integers, and stops before the next expression on a Symbol result.
#[test]
fn template_coercion() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let options = CompileOptions::default();
    let source = include_str!("bigint_cases/template_coercion.js");
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let source = include_str!("bigint_cases/template_coercion_2.js");
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
        panic!("expected a conversion error");
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    let program = run(compile(
        &Local,
        include_str!("bigint_cases/read_trace.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
}
