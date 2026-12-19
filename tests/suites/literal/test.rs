//! String and template lexical grammar through the literal library.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_literal::{Error, Kind, Token, unicode_escape};
use jillclimb_utf16::{CodePoint, SourceEncoding};

fn scan(source: &str) -> Result<Token<'_>, Error> {
    jillclimb_literal::scan(source.into())
}

/// Literal values use UTF-16 and preserve unpaired surrogate escapes.
#[test]
fn string_values() -> Result<(), Error> {
    let source = r#""'\b\t\n\v\f\r\x61\u0062\u{1F602}🦀\uDC00\u{D800}\0\q\"\\""#;
    let token = scan(source)?;
    assert_eq!(token.raw(), source);
    assert_eq!(token.kind(), Kind::String);
    assert!(!token.legacy());
    assert!(token.template_raw().is_none());
    assert!(token.cooked().unwrap().eq([
        39, 8, 9, 10, 11, 12, 13, 97, 98, 0xd83d, 0xde02, 0xd83e, 0xdd80, 0xdc00, 0xd800, 0, 113,
        34, 92,
    ]));
    let token = scan(r"'a\'b' + more")?;
    assert_eq!(token.raw(), r"'a\'b'");
    assert!(token.cooked().unwrap().eq("a'b".encode_utf16()));
    Ok(())
}

/// In strict code only a zero escape lacking a following decimal digit survives.
#[test]
fn legacy_escapes() -> Result<(), Error> {
    let token = scan(r"'\08\09\8\9\1\17\377\400\777'")?;
    assert!(token.legacy());
    assert!(!token.invalid());
    assert!(
        token
            .cooked()
            .unwrap()
            .eq([0, 56, 0, 57, 56, 57, 1, 15, 255, 32, 48, 63, 55])
    );
    assert!(!scan(r"'\0z'")?.legacy());
    assert!(!scan(r"'\\1'")?.legacy());
    assert!(scan(r"'\00'")?.legacy());
    Ok(())
}

/// Quoted strings accept LS/PS but CR/LF require continuation escapes.
#[test]
fn line_endings() -> Result<(), Error> {
    let token = scan("'\\\n\\\r\\\r\n\\\u{2028}\\\u{2029}\u{2028}\u{2029}'")?;
    assert!(token.cooked().unwrap().eq([0x2028, 0x2029]));
    for bad in ["'ab\n'", "'ab\r'", "'\\\n\r'", "'x", "`", "}"] {
        assert_eq!(scan(bad), Err(Error::Unterminated));
    }
    for bad in ["", "label"] {
        assert_eq!(scan(bad), Err(Error::Delimiter));
    }
    let token = scan("`\r\n\\\r\\\r\n\n\r\u{2028}\u{2029}`")?;
    assert!(token.cooked().unwrap().eq([10, 10, 10, 0x2028, 0x2029]));
    assert!(
        token
            .template_raw()
            .unwrap()
            .eq([10, 92, 10, 92, 10, 10, 10, 0x2028, 0x2029])
    );
    Ok(())
}

/// Template components stop only at unescaped delimiters and exclude both
/// delimiters from their raw and cooked values.
#[test]
fn templates() -> Result<(), Error> {
    for (source, kind, raw, value) in [
        ("``", Kind::Template, "", ""),
        (r"`\`\${`", Kind::Template, r"\`\${", "`${"),
        ("`a${", Kind::TemplateHead, "a", "a"),
        ("}${", Kind::TemplateMiddle, "", ""),
        (r"}\x21`", Kind::TemplateTail, r"\x21", "!"),
    ] {
        let input = format!("{source}other");
        let token = scan(&input)?;
        assert_eq!(token.raw(), source);
        assert_eq!(token.kind(), kind);
        assert!(token.template_raw().unwrap().eq(raw.encode_utf16()));
        assert!(token.cooked().unwrap().eq(value.encode_utf16()));
    }
    Ok(())
}

/// Malformed template escapes keep their raw text and leave delimiters
/// intact. Quoted strings reject the same malformed hex and Unicode escapes.
#[test]
fn invalid_escapes() -> Result<(), Error> {
    for raw in [
        r"\x",
        r"\xF",
        r"\xFz",
        r"\u",
        r"\uF",
        r"\uFF",
        r"\uFFF",
        r"\u{",
        r"\u{}",
        r"\u{41",
        r"\u{110000}",
        r"\u{FFFFFFFFF}",
    ] {
        assert_eq!(scan(&format!("'{raw}'")), Err(Error::Escape));
        for end in ["`", "${"] {
            let input = format!("`{raw}{end}");
            let token = scan(&input)?;
            assert_eq!(token.raw(), input);
            assert!(token.invalid());
            assert!(token.cooked().is_none());
            assert!(token.template_raw().unwrap().eq(raw.encode_utf16()));
        }
    }
    for input in [r"`\1`", r"`\07`", r"`\08`", r"`\8`", r"`\9`"] {
        let token = scan(input)?;
        assert!(!token.legacy());
        assert!(token.invalid());
    }
    assert!(scan(r"`\0`")?.cooked().unwrap().eq([0]));
    Ok(())
}

/// Braced escapes admit arbitrarily many leading zeroes, then at most 10FFFF.
#[test]
fn unicode_escapes() {
    let input = format!("{{{}10ffff}}rest", "0".repeat(65_536));
    let mut chars = input.chars();
    assert_eq!(
        unicode_escape(&mut chars).map(CodePoint::value),
        Some(0x10_ffff)
    );
    assert_eq!(chars.as_str(), "rest");
    let mut chars = "D8000".chars();
    assert_eq!(
        unicode_escape(&mut chars).map(CodePoint::value),
        Some(0xd800)
    );
    assert_eq!(chars.as_str(), "0");
}

/// Raw markers carry guest surrogates through both template iterators.
/// A Unicode escape naming the same scalar keeps its literal value.
#[test]
fn template_source_encoding() -> Result<(), Error> {
    let source = include_str!("cases/template_source_encoding.raw.js");
    let token = jillclimb_literal::scan(SourceEncoding::Surrogates.text(source))?;
    assert!(token.cooked().unwrap().eq([0xd800, 0xdb80, 0xdc00]));
    assert!(
        token
            .template_raw()
            .unwrap()
            .eq([0xd800].into_iter().chain(r"\u{f0000}".encode_utf16()))
    );
    assert!(
        scan(source)?
            .cooked()
            .unwrap()
            .eq("\u{f0000}\u{f0000}".encode_utf16())
    );
    Ok(())
}
