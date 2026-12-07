//! Observable coercions in ECMA-262 Annex B `CreateHTML`.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

const METHODS: [(&str, &str, &str); 13] = [
    ("anchor", "a", "name"),
    ("big", "big", ""),
    ("blink", "blink", ""),
    ("bold", "b", ""),
    ("fixed", "tt", ""),
    ("fontcolor", "font", "color"),
    ("fontsize", "font", "size"),
    ("italics", "i", ""),
    ("link", "a", "href"),
    ("small", "small", ""),
    ("strike", "strike", ""),
    ("sub", "sub", ""),
    ("sup", "sup", ""),
];

fn check(source: &str, expected: &[u16]) {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!("missing primitive string");
        };
        realm
            .with_string(id, |actual| assert_eq!(actual, expected, "{source}"))
            .unwrap();
    }
}

/// Receiver coercion can replace the attribute's conversion hook. Only
/// named attributes invoke it. Both strings preserve lone surrogates.
#[test]
fn late_attribute_conversion() {
    let source = r#"(function() {
        let log = '';
        const attr = { [Symbol.toPrimitive]() { throw 'premature conversion' } };
        const receiver = {
            [Symbol.toPrimitive](hint) {
                log += 'R' + hint;
                attr[Symbol.toPrimitive] = function(hint) {
                    log += 'A' + hint;
                    return '"&"\udfff';
                };
                return '\ud800<"&';
            }
        };
        const result = String.prototype.METHOD.call(receiver, attr);
        return log + result;
    })()"#;
    for (name, tag, attribute) in METHODS {
        let mut expected: Vec<_> = "Rstring".encode_utf16().collect();
        if attribute.is_empty() {
            expected.extend(format!("<{tag}>").encode_utf16());
        } else {
            expected.extend(format!("Astring<{tag} {attribute}=\"&quot;&&quot;").encode_utf16());
            expected.extend([0xdfff, u16::from(b'"'), u16::from(b'>')]);
        }
        expected.push(0xd800);
        expected.extend(format!("<\"&</{tag}>").encode_utf16());
        check(&source.replace("METHOD", name), &expected);
    }
}

/// Nullish and symbolic receivers reject before reading the attribute.
/// Abrupt conversions preserve thrown object identity and stop later effects.
#[test]
fn abrupt_conversion() {
    let source = r"(function() {
        let log = '';
        const marker = {};
        const bad = {toString() { log += '!'; throw marker }};
        const receiver = {toString() { log += 'R'; return 18446744073709551617n }};
        const attr = {toString() { log += 'A'; return -0 }};
        function attempt(x, y) {
            try { return String.prototype.fontsize.call(x, y) }
            catch (e) {
                log += e === marker ? 'M' : e instanceof TypeError ? 'T' : '?';
            }
        }
        attempt(null, bad);
        attempt(undefined, bad);
        attempt(Symbol(), bad);
        attempt(bad, attr);
        attempt(receiver, bad);
        attempt(receiver, Symbol());
        const result = attempt(receiver, attr);
        return log + result;
    })()";
    let expected = "TTT!MR!MRTRA<font size=\"0\">18446744073709551617</font>";
    check(source, &expected.encode_utf16().collect::<Vec<_>>());
}
