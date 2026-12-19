#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error;
use std::io;

use jillclimb_regexp_text::{
    CaptureNumber, Captures, Context, Cursor, Error, Escape, Flags, Quantifier, Syntax,
};

/// Flags have exact ASCII spelling, no duplicates and mutually exclusive Unicode modes.
#[test]
fn flags() {
    let f = Flags::parse(&"ygmidsv".encode_utf16().collect::<Vec<_>>()).unwrap();
    assert!(f.sticky() && f.global() && f.multiline() && f.ignore_case());
    assert!(f.indices() && f.dot_all() && f.full_unicode() && f.unicode_sets());
    assert!(!f.unicode());
    for bad in ["giig", "uv", "vu", "U", r"\u0067", "υ"] {
        assert!(Flags::parse(&bad.encode_utf16().collect::<Vec<_>>()).is_none());
        assert!(Cursor::literal(&format!("/./{bad}")).is_none());
    }
}

/// The pattern retains its guest surrogate mapping and flags retain source order.
#[test]
fn literal_spelling() {
    let source = jillclimb_utf16::SourceEncoding::Surrogates.text("/\u{f0000}/yg");
    let literal = jillclimb_regexp_text::Literal::read(source).unwrap();
    assert!(literal.pattern().eq([0xd800]));
    assert!(literal.letters().eq("yg".encode_utf16()));
}

/// Scope modifiers never override the mode or admit duplicate modifiers.
#[test]
fn modifiers() {
    let (mut cursor, f) = Cursor::literal("/is-m:/mu").unwrap();
    let scoped = cursor.modifiers(f).unwrap();
    assert!(scoped.ignore_case() && scoped.dot_all() && !scoped.multiline());
    assert!(scoped.unicode());
    assert!(cursor.done());
    for bad in ["ii:", "i-i:", "-:", "-mm:", "uy:", "-y:", "i-m-s:"] {
        let with_delimiters = format!("/{bad}/");
        let (mut cursor, f) = Cursor::literal(&with_delimiters).unwrap();
        assert!(cursor.modifiers(f).is_none());
    }
}

/// Full Unicode mode joins only literal pairs or two matching four-digit escapes.
#[test]
fn surrogates() {
    let (mut cursor, _) = Cursor::literal("/𐀀/").unwrap();
    let mut by_unit = cursor.clone();
    assert_eq!(cursor.point(true), Some(0x1_0000));
    assert_eq!(by_unit.point(false), Some(0xd800));
    assert_eq!(by_unit.point(false), Some(0xdc00));
    assert!(cursor.done() && by_unit.done());
    for (text, expected, end) in [
        (r"/\ud800\udc00/u", 0x1_0000, true),
        (r"/\ud800\udc00/", 0xd800, false),
        (r"/\ud800\u{dc00}/u", 0xd800, false),
        (r"/\u{10ffff}/v", 0x10_ffff, true),
    ] {
        let (mut cursor, flags) = Cursor::literal(text).unwrap();
        assert!(cursor.eat(b'\\'));
        assert_eq!(
            cursor.escape(flags, Context::Atom, Captures::default(), &mut || Ok::<
                _,
                Infallible,
            >(
                ()
            )),
            Ok(Escape::Point(expected))
        );
        assert_eq!(cursor.done(), end);
    }
    let mut cursor = Cursor::pattern(&[0xd801, 0, 0xd800]);
    assert_eq!(cursor.point(true), Some(0xd801));
    assert_eq!(cursor.point(true), Some(0));
    assert_eq!(cursor.point(true), Some(0xd800));
}

/// Decimal escape classification uses the complete capture count and all digits.
#[test]
fn legacy_escapes() {
    let (mut cursor, f) = Cursor::literal(r"/\2\20\400\c1(.)[(](?<a>)(?<=x)/").unwrap();
    let captures = cursor
        .clone()
        .captures(f, &mut || Ok::<_, Infallible>(()))
        .unwrap();
    assert_eq!(captures.count, 2);
    assert!(captures.named);
    for expected in [
        Escape::Backref(CaptureNumber::new(2).unwrap()),
        Escape::Point(16),
        Escape::Point(32),
    ] {
        assert!(cursor.eat(b'\\'));
        assert_eq!(
            cursor.escape(f, Context::Atom, captures, &mut || Ok::<_, Infallible>(())),
            Ok(expected)
        );
    }
    assert!(cursor.eat(b'0'));
    assert!(cursor.eat(b'\\'));
    assert_eq!(
        cursor.escape(f, Context::Atom, captures, &mut || Ok::<_, Infallible>(())),
        Ok(Escape::Point(92))
    );
    assert!(cursor.eat(b'c') && cursor.eat(b'1'));
}

/// Large quantifier bounds compare exactly. Malformed prefixes are left for legacy literals.
#[test]
fn quantifiers() {
    let (mut q, _) = Cursor::literal("/{00001,00012}?/").unwrap();
    assert_eq!(
        q.quantifier(&mut || Ok::<_, Infallible>(())),
        Ok(Some(Quantifier {
            min: 1,
            max: Some(12),
            lazy: true
        }))
    );
    let (mut q, _) = Cursor::literal("/{18446744073709551617,0018446744073709551616}/").unwrap();
    assert_eq!(
        q.quantifier(&mut || Ok::<_, Infallible>(())),
        Err(Error::Syntax(Syntax::Quantifier))
    );
    let (mut q, _) = Cursor::literal("/{18,17x}/").unwrap();
    assert_eq!(q.quantifier(&mut || Ok::<_, Infallible>(())), Ok(None));
    assert!(q.eat(b'{'));
}

/// Meter failures stay terminal during an otherwise unbounded numeric scan.
#[test]
fn metering() {
    let (mut q, _) = Cursor::literal("/{00100}/").unwrap();
    assert_eq!(q.quantifier(&mut || Err(42)), Err(Error::Work(42)));
    let (mut q, _) = Cursor::literal(r"/\u{000001}/").unwrap();
    assert_eq!(q.name_character(&mut || Err(42)), Err(Error::Work(42)));
}

/// Saturation cannot hide descending decimal bounds. Refusal during the
/// second pass preserves the cursor and typed cause without displaying it.
#[test]
fn saturated_bounds_preserve_order_and_work_errors() {
    let lower = "18446744073709551617";
    for (a, b, valid) in [
        (lower, "100000000000000000000", true),
        ("100000000000000000000", lower, false),
        (lower, "00018446744073709551617", true),
    ] {
        let literal = format!("/{{{a},{b}}}/");
        let (mut cursor, _) = Cursor::literal(&literal).unwrap();
        let result = cursor.quantifier(&mut || Ok::<_, Infallible>(()));
        if valid {
            assert_eq!(
                result,
                Ok(Some(Quantifier {
                    min: u64::MAX,
                    max: Some(u64::MAX),
                    lazy: false
                }))
            );
            assert!(cursor.done());
        } else {
            assert_eq!(result, Err(Error::Syntax(Syntax::Quantifier)));
        }
    }
    let literal = format!("/{{{lower},{lower}}}?/");
    for stop in 0..3 * lower.len() {
        let (mut cursor, _) = Cursor::literal(&literal).unwrap();
        let mut work = 0;
        let failure = cursor
            .quantifier(&mut || {
                if work == stop {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "private"));
                }
                work += 1;
                Ok(())
            })
            .unwrap_err();
        assert!(matches!(failure, Error::Work(_)));
        let cause = error::Error::source(&failure).unwrap();
        assert_eq!(
            cause.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(cause.to_string(), "private");
        assert_eq!(
            failure.to_string(),
            "regular expression processing interrupted"
        );
        assert_eq!(
            cursor.quantifier(&mut || Ok::<_, Infallible>(())),
            Ok(Some(Quantifier {
                min: u64::MAX,
                max: Some(u64::MAX),
                lazy: true,
            }))
        );
        assert!(cursor.done());
    }
}

/// Local diagnostics remain distinguishable without exposing the pattern
/// or attributing a host cause to a guest syntax error.
#[test]
fn local_errors_have_no_host_cause() {
    for (cause, message) in [
        (Syntax::Pattern, "invalid RegExp pattern or flags"),
        (Syntax::AtomCharacter, "invalid atom character"),
        (Syntax::Quantifier, "invalid quantifier"),
        (Syntax::Backreference, "invalid backreference"),
    ] {
        let issue = Error::<Infallible>::Syntax(cause);
        assert_eq!(issue.to_string(), message);
        let source = error::Error::source(&issue).unwrap();
        assert_eq!(source.downcast_ref::<Syntax>(), Some(&cause));
        assert!(source.source().is_none());
    }
    for (fault, message) in [
        (
            Error::<Infallible>::Capacity,
            "insufficient regular expression storage",
        ),
        (
            Error::Overflow,
            "regular expression representation overflow",
        ),
        (
            Error::Unsupported,
            "unsupported regular expression operation",
        ),
        (Error::InvalidState, "invalid regular expression state"),
    ] {
        assert_eq!(fault.to_string(), message);
        assert!(error::Error::source(&fault).is_none());
    }
}

/// An incomplete hexadecimal escape can fall back to an identity escape
/// only in legacy mode. Failed lookahead must leave the following digit.
#[test]
fn incomplete_escapes_and_delimiters() {
    for text in ["", "/", "/gi", "//giu"] {
        assert!(Cursor::literal(text).is_none());
    }
    for ch in ['x', 'u'] {
        for suffix in ["", "u", "v"] {
            let literal = format!("/\\{ch}0/{suffix}");
            let (mut cursor, flags) = Cursor::literal(&literal).unwrap();
            assert!(cursor.eat(b'\\'));
            let result = cursor.escape(flags, Context::Atom, Captures::default(), &mut || {
                Ok::<_, Infallible>(())
            });
            if suffix.is_empty() {
                assert_eq!(result, Ok(Escape::Point(u32::from(ch))));
                assert!(cursor.eat(b'0') && cursor.done());
            } else {
                assert_eq!(result, Err(Error::Syntax(Syntax::Pattern)));
            }
        }
    }
    let (mut cursor, flags) = Cursor::literal(r"/\f\v{01x}/").unwrap();
    for expected in [12, 11] {
        assert!(cursor.eat(b'\\'));
        assert_eq!(
            cursor.escape(flags, Context::Atom, Captures::default(), &mut || Ok::<
                _,
                Infallible,
            >(
                ()
            )),
            Ok(Escape::Point(expected))
        );
    }
    assert_eq!(cursor.quantifier(&mut || Ok::<_, Infallible>(())), Ok(None));
    assert!(cursor.eat(b'{') && cursor.eat(b'0') && cursor.eat(b'1'));
}

/// The whole match cannot enter group storage and a number cannot wrap.
#[test]
fn group_number_bounds() {
    assert!(CaptureNumber::new(0).is_none());
    assert_eq!(CaptureNumber::FIRST.index(), Some(0));
    assert!(CaptureNumber::new(u32::MAX).unwrap().next().is_none());
}
