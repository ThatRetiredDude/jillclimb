//! Tests for `RegExp` text generation before guest string allocation.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_regexp_escape::{escape, source};

fn collect(pieces: impl Iterator<Item = impl AsRef<[u16]>>) -> Vec<u16> {
    let mut output = Vec::new();
    for piece in pieces {
        let units = piece.as_ref();
        assert!((1..=6).contains(&units.len()));
        output.extend_from_slice(units);
    }
    output
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Leading ASCII letters and digits cannot extend preceding escapes.
/// Syntax and other punctuation have different escape rules.
#[test]
fn escape_ascii() {
    for (input, expected) in [
        ("", ""),
        ("abc09", r"\x61bc09"),
        ("Z12", r"\x5a12"),
        ("09", r"\x309"),
        ("_a", "_a"),
        (r"^$\.*+?()[]{}|/", r"\^\$\\\.\*\+\?\(\)\[\]\{\}\|\/"),
        (
            ",-=<>#&!%:;@~'`\"",
            r"\x2c\x2d\x3d\x3c\x3e\x23\x26\x21\x25\x3a\x3b\x40\x7e\x27\x60\x22",
        ),
        ("\t\n\u{b}\u{c}\r ", r"\t\n\v\f\r\x20"),
        ("\0\x08\x1f\x7f", "\0\x08\x1f\x7f"),
    ] {
        assert_eq!(collect(escape(&units(input))), units(expected));
    }
}

/// Only ECMAScript whitespace and line terminators are escaped.
/// Valid surrogate pairs remain intact even next to lone surrogates.
#[test]
fn escape_unicode() {
    assert_eq!(
        collect(escape(&units("\u{a0}\u{1680}\u{2028}\u{2029}\u{feff}"))),
        units(r"\xa0\u1680\u2028\u2029\ufeff"),
    );
    let ordinary = units("é\u{85}\u{180e}\u{200b}💬");
    assert_eq!(collect(escape(&ordinary)), ordinary);
    assert_eq!(
        collect(escape(&[0xd800, 0xd83d, 0xdcac, 0xdfff, 0x61, 0xdbff])),
        units(r"\ud800💬\udfffa\udbff"),
    );
}

/// Source output preserves existing escapes and bracketed solidi,
/// escapes raw line terminators, and is idempotent.
#[test]
fn source_literal() {
    for (pattern, expected) in [
        ("", "(?:)"),
        ("a/b", r"a\/b"),
        (r"a\/b", r"a\/b"),
        (r"[a/b]/c", r"[a/b]\/c"),
        (r"[]\]/", r"[]\]\/"),
        (r"\[/[\]/]/", r"\[\/[\]/]\/"),
        (r"\\/", r"\\\/"),
        ("\n\r\u{2028}\u{2029}", r"\n\r\u2028\u2029"),
        ("\\\n\\\r\\\u{2028}\\\u{2029}", r"\n\r\u2028\u2029"),
        ("\\\\\n", r"\\\n"),
        ("[\n\\\u{2029}]", r"[\n\u2029]"),
    ] {
        let output = collect(source(&units(pattern)));
        assert_eq!(output, units(expected));
        assert_eq!(collect(source(&output)), output);
    }
    let malformed_utf16 = [0xd800, 0x61, 0xdfff];
    assert_eq!(collect(source(&malformed_utf16)), malformed_utf16);
}

/// Dropping or copying an iterator mid-flight preserves the remaining work.
#[test]
fn output_can_be_resumed() {
    let input = units("a-💬");
    let mut escaped = escape(&input);
    assert_eq!(escaped.next().unwrap().as_ref(), units(r"\x61"));
    assert_eq!(collect(escaped.clone()), collect(escaped));
    let input = units("[/]/");
    let mut pattern = source(&input);
    assert_eq!(pattern.next().unwrap().as_ref(), units("["));
    assert_eq!(collect(pattern.clone()), units(r"/]\/"));
    assert_eq!(collect(pattern), units(r"/]\/"));
}
