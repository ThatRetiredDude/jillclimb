#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use regexp_text::{Captures, Context, Cursor, Error, Escape, Flags, Quantifier};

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
    for expected in [Escape::Backref(2), Escape::Point(16), Escape::Point(32)] {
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
        Err(Error::Syntax)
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
