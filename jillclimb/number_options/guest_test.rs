//! Observable locale and digit-option reads through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use host::{Local, run};
use jillclimb::{CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile};

fn expect_true(source: &str) {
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

/// Reads, active conversions and error checks must interleave exactly as
/// specified. Inactive fraction limits are still read without coercion.
#[test]
fn option_order() {
    expect_true(
        r"
        var log = '';
        var opts = {};
        function watch(key, marker, value) {
            Object.defineProperty(opts, key, {get: function() {
                log += marker;
                return value;
            }});
        }
        function count(marker, n) {
            return {valueOf: function() {
                log += marker;
                return n;
            }};
        }
        watch('localeMatcher', 'a', 'lookup');
        watch('numberingSystem', 'b', 'latn');
        watch('style', 'c', {toString: function() {log += 'C';return 'decimal';}});
        watch('currency', 'd', 'EUR');
        watch('currencyDisplay', 'e', 'name');
        watch('currencySign', 'f', 'accounting');
        watch('unit', 'g', 'liter');
        watch('unitDisplay', 'h', 'long');
        watch('notation', 'i', 'standard');
        watch('minimumIntegerDigits', 'j', count('J', 1));
        watch('minimumFractionDigits', 'k', count('K', 500));
        watch('maximumFractionDigits', 'l', count('L', 300));
        watch('minimumSignificantDigits', 'm', count('M', 2));
        watch('maximumSignificantDigits', 'n', count('N', 4));
        watch('roundingIncrement', 'o', count('O', 1));
        watch('roundingMode', 'p', 'ceil');
        watch('roundingPriority', 'q', 'auto');
        watch('trailingZeroDisplay', 'r', 'auto');
        watch('compactDisplay', 's', 'long');
        watch('useGrouping', 't', {toString: function() { log += 'T'; return 'min2'; }});
        watch('signDisplay', 'u', 'always');
        var fmt = Intl.NumberFormat('en', opts);
        log === 'abcCdefghijJklmnoOpqrMNstTu' && fmt.format(1234.1) === '+1235' &&
            fmt.resolvedOptions().minimumFractionDigits === undefined;
    ",
    );
}

/// A locale getter can mutate the list. A later option getter can change
/// properties without replacing previously captured precision values.
#[test]
fn mutation() {
    expect_true(
        r"
        var log = '';
        var locales = {length: {valueOf: function() {log += 'a'; return 3;}}};
        Object.defineProperty(locales, '0', {get: function () {
            log += 'b';
            locales[1] = {toString: function() {log += 'c';return 'eng-gb-u-nu-mathbold';}};
            return 'fr';
        }});
        var opts = {minimumFractionDigits: {valueOf: function(){log += 'f';return 2;}}};
        Object.defineProperty(opts, 'roundingMode', {get: function () {
            log += 'd';
            opts.minimumFractionDigits = 8;
            return {toString: function () { log += 'e'; return 'halfEven'; }};
        }});
        var fmt = new Intl.NumberFormat(locales, opts);
        var resolved = fmt.resolvedOptions();
        log === 'abcdef' && resolved.locale === 'en-u-nu-mathbold' &&
            resolved.minimumFractionDigits === 2 && fmt.format(2) === '𝟐.𝟎𝟎';
    ",
    );
}

/// A primitive option receiver is boxed only for observable getters.
/// Mutations of the first getter's receiver reach subsequent getters.
#[test]
fn inherited_options() {
    expect_true(
        r"
        var saved;
        Object.defineProperty(Number.prototype, 'localeMatcher', {get: function() {
            saved = this;
            this.style = 'percent';
            return 'best fit';
        }});
        Object.defineProperty(Number.prototype, 'signDisplay', {get: function() {
            if (this !== saved) throw 1;
            return 'always';
        }});
        var fmt = Intl.NumberFormat('en', 42);
        saved.valueOf() === 42 && fmt.format(0.5) === '+50%';
    ",
    );
}

/// The intrinsic locale formatter reads the original Number slot and
/// observes locale and digit hooks even after replacement of Intl methods.
#[test]
fn locale_string() {
    expect_true(
        r"
        var log = '';
        var boxed = new Number(-12.5);
        boxed.valueOf = function() { throw true; };
        var locales = [{toString: function() {log += 'a'; return 'en-u-nu-mathbold';}}];
        var opts = {minimumFractionDigits: {valueOf: function() {log += 'c'; return 3;}}};
        Object.defineProperty(opts, 'trailingZeroDisplay', {get: function() {
            log += 'b';
            opts.minimumFractionDigits = 1;
            return 'auto';
        }});
        Intl.NumberFormat = function() { throw true; };
        boxed.toLocaleString(locales, opts) === '-𝟏𝟐.𝟓𝟎𝟎' && log === 'abc' &&
            Number.prototype.toLocaleString.call(-0) === '-0';
    ",
    );
}

/// Receiver validation takes precedence over locale access. For a valid
/// receiver, even NaN, locale and option exceptions remain observable.
#[test]
fn locale_receiver() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate(
        r"
        var meth = Number.prototype.toLocaleString;
        var hook = {toString: function() {throw false;}};
        var fake = Object.create(Number.prototype);
    ",
    )
    .unwrap();
    let Err(ExecutionError::Exception(reason)) = evaluate("meth.call(fake, [hook])") else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    for source in [
        "meth.call(0, [hook])",
        "meth.call(NaN, 'en', {style: hook})",
    ] {
        assert!(matches!(
            evaluate(source),
            Err(ExecutionError::Exception(Value::Boolean(false)))
        ));
    }
}

/// A coercion result of undefined is a supplied value. Throws survive
/// unchanged, and a foreign exception cannot mask a prior range error.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate("var empty = {valueOf: function(){}, toString: function(){}};").unwrap();
    for key in [
        "localeMatcher",
        "style",
        "minimumIntegerDigits",
        "maximumFractionDigits",
        "useGrouping",
    ] {
        let source = format!("Intl.NumberFormat('en', {{ {key}: empty }})");
        let Err(ExecutionError::Exception(reason)) = evaluate(&source) else {
            panic!("{key}")
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    }
    evaluate(
        r"
        var opts = {};
        Object.defineProperty(opts, 'style', {get: function() {throw true;}});
    ",
    )
    .unwrap();
    let Err(ExecutionError::Exception(reason)) =
        evaluate("Intl.NumberFormat(['en', 'bad_tag'], opts)")
    else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    assert!(matches!(
        evaluate("Intl.NumberFormat(['en'], opts)"),
        Err(ExecutionError::Exception(Value::Boolean(true)))
    ));
}
