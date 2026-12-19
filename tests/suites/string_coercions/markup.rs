//! Observable coercions in ECMA-262 Annex B `CreateHTML`.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, ValueHandle, compile};
use jillclimb_host::{Local, run};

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
        let ValueHandle::String(id) = run(realm.execute_value(&program)).unwrap() else {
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
    let source = include_str!("markup_cases/late_attribute_conversion.js.in");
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
    let source = include_str!("markup_cases/abrupt_conversion.js");
    let expected = "TTT!MR!MRTRA<font size=\"0\">18446744073709551617</font>";
    check(source, &expected.encode_utf16().collect::<Vec<_>>());
}
