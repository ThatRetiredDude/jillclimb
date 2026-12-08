//! Values observed through the embedding API, with no access to VM internals.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    BigIntId, CompileOptions, ErrorKind, ExecutionError, Fault, Policy, Pristine, Realm, Value,
    compile,
};

/// Decoded literals survive discarding the source, and their handles refer
/// only to the executing realm's canonical integer store.
#[test]
fn compile_once_intern_per_realm() {
    let policy = Policy::default();
    let source = String::from("0x1_ffff_ffff_0000_0000_abcd_1234n");
    let options = CompileOptions::default();
    let program = run(compile(&Local, &source, options, &policy)).unwrap();
    drop(source);
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    let first = Realm::from_template(&Local, &policy, &pristine);
    let second = Realm::from_template(&Local, &policy, &pristine);
    let Value::BigInt(id) = run(first.execute(&program)).unwrap() else {
        panic!("expected a BigInt");
    };
    assert!(matches!(
        second.with_bigint(id, |_, _| ()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let other = run(compile(&Local, "42n", options, &policy)).unwrap();
    let previous = run(second.execute(&other)).unwrap();
    for realm in [&first, &second] {
        let Value::BigInt(value) = run(realm.execute(&program)).unwrap() else {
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
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::BigInt(value));
    }
    assert_eq!(run(second.execute(&other)).unwrap(), previous);
    assert_eq!(run(first.execute(&program)).unwrap(), Value::BigInt(id));
}

/// Equal integers with different literal spellings compare strictly equal.
/// Only zero is falsy, regardless of its source radix or leading zeroes.
#[test]
fn canonical_literals_drive_branches() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        "0x10000000000000001n === 18446744073709551617n",
        "0b00n === 0o0n",
        "0O1_7n === BigInt('0o17') && Number('0B11') === 0b1_1",
        "0x10n === BigInt('0X10') && Number.isNaN(Number('0x1_0')) && parseInt('0x1_0') === 1",
        "Number.isNaN(Number('-0x10')) && -0X10n === BigInt('-16') && parseInt('-0X10') === -16",
        "BigInt('017') === 17n && Number('017') === 17 && parseInt('0b11') === 0",
        "0x00n ? false : true",
        "0x100000000n ? true : false",
        "typeof 0n === 'bigint'",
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
    use jillclimb_interpreter::bytecode::{BytecodeError, Constant};
    use jillclimb_interpreter::{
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

    let source = String::from("0x1_0000_0000_00ff_00aan");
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
        let Value::BigInt(id) = run(realm.execute(&loaded)).unwrap() else {
            panic!("expected exact integer")
        };
        realm
            .with_bigint(id, |negative, limbs| {
                assert!(!negative);
                assert_eq!(limbs, [0x00ff_00aa, 0, 1]);
            })
            .unwrap();
        assert_eq!(run(realm.execute(&fresh)).unwrap(), Value::BigInt(id));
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
        assert!(matches!(
            run(realm.execute(program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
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
        "BigInt",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::Object(function) = run(realm.execute(&program)).unwrap() else {
        panic!("missing BigInt constructor");
    };
    let invalid = Value::BigInt(BigIntId::new(1));
    let input = Value::Number(-3.0);
    for (receiver, args) in [
        (invalid, &[input][..]),
        (Value::Undefined, &[input, invalid][..]),
    ] {
        assert!(matches!(
            run(realm.call(function, receiver, args)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    let value = run(realm.call(function, Value::Undefined, &[input])).unwrap();
    let Value::BigInt(id) = value else {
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
        "BigInt('18446744073709551615') === 0xffff_ffff_ffff_ffffn",
        "BigInt.asUintN(64, '-1') === 0xffff_ffff_ffff_ffffn",
        "const view = new DataView(new ArrayBuffer(8)), wide = '0X100000000000000000000000000000001'; \
         view.setBigUint64(0, wide); \
         try { view.setBigInt64(0, wide + '0!'); false } \
         catch (e) { e instanceof SyntaxError && view.getBigUint64(0) === 1n }",
        "(0xffffn).toString(16) === 'ffff'",
        "(12345678901234567890n).toLocaleString() === '12,345,678,901,234,567,890'",
        "BigInt({valueOf: function () { return 7; }}) === 7n",
        "let n = 0; let a = {valueOf: function () { n = 1; return 4; }}; \
         let b = {valueOf: function () { n += 2; return '17'; }}; \
         BigInt.asUintN(a, b) === 1n && n === 3",
        "try { BigInt({valueOf: function () { throw 12n; }}) } catch (e) { e === 12n }",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|err| panic!("{source} failed compilation: {err}"));
        let result =
            run(realm.execute(&program)).unwrap_or_else(|err| panic!("{source} failed: {err}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
    for (source, kind) in [
        ("BigInt('1.0')", ErrorKind::Syntax),
        ("BigInt.asIntN(0, 2)", ErrorKind::Type),
        ("new BigInt(1)", ErrorKind::Type),
        (
            "new Temporal.Instant('0X100000000000000000000000000000001')",
            ErrorKind::Range,
        ),
        (
            "new Temporal.Instant('0X100000000000000000000000000000001!')",
            ErrorKind::Syntax,
        ),
        (
            "(42n).toString({valueOf: function () { return undefined; }})",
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
        "(-3n)**5n === -243n",
        "(1n << 128n) - 1n === 0xffffffffffffffffffffffffffffffffn",
        "const carry = 0xffffffffffffffffn + 1n; \
         (carry ^ -1n) === -0x10000000000000001n && (carry ^ -carry) === -0x20000000000000000n",
        "-11n / 3n === -3n && -11n % 3n === -2n",
        "-1n < -0.5 && 9007199254740993n > 9007199254740992",
        "-2147483647n > -2147483648",
        "const tie = 1n - (1n << 54n), rounded = Number(tie); \
         rounded === -18014398509481984 && tie > rounded && rounded < tie && tie != rounded",
        "const overflow = (1n << 1024n) - (1n << 970n); \
         Number(overflow - 1n) === Number.MAX_VALUE && Number(overflow) === Infinity && \
         overflow < Infinity && -overflow > -Infinity",
        "0x41n == '065' && 1n != '1.0' && !(1n < '1.0')",
        "'x' + -5n === 'x-5' && -5n + 'y' === '-5y'",
        "let x = 2n; x++ === 2n && --x === 2n && ~x === -3n",
        "let trace = ''; let l = {valueOf: function () { trace += 'L'; return 7n; }}; \
         let r = {valueOf: function () { trace += 'R'; return l - 3n; }}; \
         l * r === 28n && trace === 'LRL'",
        "try { 2n + {valueOf: function () { throw 42n; }}; } catch (e) { e === 42n }",
        "0n < {valueOf: function () { return 0.5; }}",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|err| panic!("cannot compile {source} ({err})"));
        let result = run(realm.execute(&program))
            .unwrap_or_else(|err| panic!("cannot execute {source} ({err})"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
    for (source, kind) in [
        ("1n + 1", ErrorKind::Type),
        ("1n >>> 0n", ErrorKind::Type),
        ("+1n", ErrorKind::Type),
        ("1n / 0n", ErrorKind::Range),
        ("1n ** -1n", ErrorKind::Range),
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
            let source = "let n = 520; let x = {valueOf: function () { return --n ? -x : 1n; }}; \
                      try { -x === 1n } catch (e) { false }";
            let options = CompileOptions::default();
            let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
            let mut limited = Policy::permissive();
            limited.set(
                jillclimb_interpreter::Resource::Frames,
                jillclimb_interpreter::Limit::Finite(1040),
            );
            for policy in [&Policy::default(), &limited] {
                let realm = Realm::new(&Local, policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(
                        jillclimb_interpreter::Resource::Frames
                    )))
                ));
            }
            limited.set(
                jillclimb_interpreter::Resource::Frames,
                jillclimb_interpreter::Limit::Finite(1041),
            );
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
    let source = r"
        let trace = 0;
        let input = {
            valueOf: function () { trace = 2; return 1n; },
            toString: function () { trace = 1; return -9007199254740993n; }
        };
        `x${input}:${trace}` === 'x-9007199254740993:1'
    ";
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let source = r"
        input.toString = function () { return Symbol(); };
        `${input}${trace++}`
    ";
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
        panic!("expected a conversion error");
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    let program = run(compile(&Local, "trace", options, &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(1.0));
}
