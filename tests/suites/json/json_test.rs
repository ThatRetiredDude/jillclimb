//! JSON syntax, source records and interruption through the parser API.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error;
use std::io;

use jillclimb_json::{Kind, Member, ParseError, Record, Text};

const UNLIMITED: fn() -> Result<(), Infallible> = || Ok(());

fn read(source: &[u16]) -> Result<Vec<Record<()>>, ParseError<Infallible>> {
    let count = jillclimb_json::measure(source, UNLIMITED)?;
    let mut records = vec![Record::default(); count];
    assert_eq!(
        jillclimb_json::parse(source, &mut records, UNLIMITED)?,
        count
    );
    Ok(records)
}

fn decode(text: Text, source: &[u16]) -> Vec<u16> {
    let mut out = vec![0; text.units()];
    text.decode(source, &mut out, UNLIMITED).unwrap();
    out
}

fn units(source: &str) -> Vec<u16> {
    source.encode_utf16().collect()
}

/// Parent links and source ranges survive nested empty containers, punctuation
/// within strings and duplicate names with different source spellings.
#[test]
fn records_follow_source_order() {
    let source = units(r#" {"a":[ {"[\"],:": {}}, [] ],"\u0061":-0.0E+30,"__proto__":null} "#);
    let records = read(&source).unwrap();
    assert_eq!(records.len(), 7);
    assert_eq!(records[0].member(), Member::Root);
    assert_eq!(records[0].span(), 1..source.len() - 1);
    assert_eq!(records[1].kind(), Kind::Array(2));
    assert_eq!(
        records[2].member(),
        Member::Element {
            parent: 1,
            index: 0
        }
    );
    assert_eq!(records[3].kind(), Kind::Object);
    assert_eq!(records[4].kind(), Kind::Array(0));
    assert_eq!(
        records[4].member(),
        Member::Element {
            parent: 1,
            index: 1
        }
    );
    assert_eq!(records[5].kind(), Kind::Number);
    assert_eq!(source[records[5].span()], units("-0.0E+30"));
    assert_eq!(records[6].kind(), Kind::Null);
    for (child, expected_parent, name) in [
        (1, 0, "a"),
        (3, 2, "[\"],:"),
        (5, 0, "a"),
        (6, 0, "__proto__"),
    ] {
        let Member::Property { parent, key } = records[child].member() else {
            panic!("expected named member")
        };
        assert_eq!(parent, expected_parent);
        assert_eq!(decode(key, &source), units(name));
    }
}

/// Decoding preserves lone surrogates, Unicode separators and escaped controls.
#[test]
fn strings_are_code_units() {
    let mut source = units(r#""\uDEAD\uD834\uDd1e\b\f\n\r\t\/\\\"\u0000"#);
    source.extend([0x2028, 0x2029, 0xd800, 34]);
    let Kind::String(text) = read(&source).unwrap()[0].kind() else {
        panic!("expected string")
    };
    assert_eq!(
        decode(text, &source),
        [
            0xdead, 0xd834, 0xdd1e, 8, 12, 10, 13, 9, 47, 92, 34, 0, 0x2028, 0x2029, 0xd800
        ]
    );
}

/// Only JSON grammar is accepted. Script expression syntax and replacement
/// characters outside strings cannot substitute for JSON tokens.
#[test]
fn rejects_non_json() {
    for input in [
        "",
        " \r\n ",
        "\u{feff}{}",
        "0\u{a0}",
        "truefalse",
        "nullx",
        "[0 1]",
        "[0,]",
        "[,0]",
        "[}",
        "[{]}",
        "[]{}",
        "{ a : 0 }",
        r#"{"a"0}"#,
        r#"{"":0,}"#,
        "({})",
        "+1",
        "-01",
        ".1",
        "0.",
        "0x10",
        "1_000",
        "1e",
        "1e+",
        "NaN",
        "Infinity",
        "-",
        "'x'",
        "\"\n\"",
        "\"\0\"",
        "\"unfinished",
        r#""\v""#,
        r#""\u000""#,
        r#""\uZ000""#,
        "1\u{fffd}",
        "/* */[]",
    ] {
        assert!(
            matches!(read(&units(input)), Err(ParseError::Syntax(_))),
            "{input:?}"
        );
    }
    for input in [
        " \ttrue\r\n",
        "false",
        "-0",
        "0e-1",
        "-10.20E+99",
        "1e10000",
    ] {
        assert!(read(&units(input)).is_ok(), "{input:?}");
    }
}

/// The storage requirement tracks nesting while the native stack remains flat.
#[test]
fn deep_nesting_is_iterative() {
    let depth = 100_000;
    let mut source = vec![u16::from(b'['); depth];
    assert_eq!(
        jillclimb_json::measure(&source, UNLIMITED),
        Err(ParseError::Syntax(depth))
    );
    source.resize(depth * 2, u16::from(b']'));
    let records = read(&source).unwrap();
    assert_eq!(records.len(), depth);
    assert_eq!(records[depth - 1].kind(), Kind::Array(0));
    assert_eq!(records[0].span(), 0..source.len());
}

/// Every input unit in each pass can be interrupted. A short buffer is
/// reported separately from invalid JSON and from exhausted fuel.
#[test]
fn work_and_storage_are_checked() {
    let source = units(r#""\u0000X""#);
    let mut records = [Record::<()>::default()];
    assert_eq!(
        jillclimb_json::parse(&source, &mut records[..0], UNLIMITED),
        Err(ParseError::Capacity)
    );
    let Kind::String(text) = read(&source).unwrap()[0].kind() else {
        panic!("expected string")
    };
    assert_eq!(
        text.decode(&source, &mut [0], UNLIMITED),
        Err(ParseError::Capacity)
    );
    for stop in 0..source.len() {
        let charge = || {
            let mut at = 0;
            move || {
                if at == stop {
                    return Err(at);
                }
                at += 1;
                Ok(())
            }
        };
        assert_eq!(
            jillclimb_json::measure(&source, charge()),
            Err(ParseError::Interrupted(stop))
        );
        assert_eq!(
            jillclimb_json::parse(&source, &mut records, charge()),
            Err(ParseError::Interrupted(stop))
        );
        assert_eq!(
            text.decode(&source, &mut [0; 2], charge()),
            Err(ParseError::Interrupted(stop))
        );
    }
}

/// Routine diagnostics never format the interrupting host's payload. The
/// embedder can still retrieve the original error by type.
#[test]
fn diagnostic_sources() {
    let error =
        jillclimb_json::measure(&units("null"), || Err(io::Error::other("private"))).unwrap_err();
    assert_eq!(error.to_string(), "JSON processing interrupted");
    let cause = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(cause.to_string(), "private");

    for (error, message) in [
        (
            jillclimb_json::raw(&units("1x"), UNLIMITED).unwrap_err(),
            "invalid JSON at code unit 1",
        ),
        (ParseError::Capacity, "invalid JSON storage capacity"),
        (ParseError::Overflow, "JSON representation overflow"),
    ] {
        assert_eq!(error.to_string(), message);
        assert!(error.source().is_none());
    }
}

/// A changed decoded length rejects even oversized scratch. Only the measured
/// prefix may be written, and retrying with the original source fills it.
#[test]
fn decode_rechecks_length() {
    let original = units(r#""\u0061b""#);
    let Kind::String(text) = read(&original).unwrap()[0].kind() else {
        panic!("expected string")
    };
    let mut scratch = [0xffff; 3];
    for changed in [r#""x""#, r#""xyz""#] {
        assert_eq!(
            text.decode(&units(changed), &mut scratch, UNLIMITED),
            Err(ParseError::Capacity)
        );
        assert_eq!(scratch[2], 0xffff);
        text.decode(&original, &mut scratch, UNLIMITED).unwrap();
        assert_eq!(scratch, [97, 98, 0xffff]);
    }
}

/// Raw JSON accepts exactly one unpadded primitive, including huge numbers.
#[test]
fn raw_json_is_primitive() {
    for input in ["true", "null", "1e400", "9007199254740993", r#"" x ""#] {
        let text = units(input);
        assert_eq!(jillclimb_json::raw(&text, UNLIMITED).unwrap().units(), text);
    }
    for input in ["", " 0", "0\n", "false\t", "[]", "{}", "1e", "false true"] {
        assert!(matches!(
            jillclimb_json::raw(&units(input), UNLIMITED),
            Err(ParseError::Syntax(_))
        ));
    }
}

fn quote(input: &[u16]) -> Vec<u16> {
    let mut out = Vec::new();
    jillclimb_json::quote(input, |unit| {
        out.push(unit);
        Ok::<_, Infallible>(())
    })
    .unwrap();
    out
}

/// Short escapes and lower-case hex follow the ECMAScript spelling. Pairs
/// survive, lone surrogates are escaped and forward slashes stay literal.
#[test]
fn quoted_strings_are_well_formed() {
    let input = [
        8, 9, 10, 12, 13, 34, 92, 47, 0, 31, 0xdacb, 0xd800, 0xdc00, 0xdefa,
    ];
    let expected = units(r#""\b\t\n\f\r\"\\/\u0000\u001f\udacb𐀀\udefa""#);
    assert_eq!(quote(&input), expected);
    for stop in 0..expected.len() {
        let mut at = 0;
        let result = jillclimb_json::quote(&input, |_| {
            if at == stop {
                return Err(at);
            }
            at += 1;
            Ok(())
        });
        assert_eq!(result, Err(stop));
    }
}

/// Every UTF-16 code unit survives the quote/parse/decode cycle.
#[test]
fn every_code_unit_round_trips() {
    let input: Vec<_> = (0..=u16::MAX).collect();
    let quoted = quote(&input);
    let Kind::String(text) = read(&quoted).unwrap()[0].kind() else {
        panic!("expected string")
    };
    assert_eq!(decode(text, &quoted), input);
}
