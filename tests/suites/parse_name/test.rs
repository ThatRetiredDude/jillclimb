#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_parse_core::{Context, Cursor, Reader};
use jillclimb_parse_name::{Method, method_prefix, static_name, units};
use jillclimb_syntax::{Kind, Node, Span};

/// Identifier and quoted keys compare by UTF-16 value, preserving lone surrogates.
#[test]
fn name_units() {
    let key = units(r"\u{10428}X").unwrap();
    assert!(key.eq(units(r"'\uD801\uDC28X'").unwrap()));
    assert!(units(r#""\ud800""#).unwrap().eq([0xd800]));
    assert!(units(r"#\u0061").unwrap().eq("#a".encode_utf16()));
}

/// A literal spelling can identify a reserved name, but a computed key never does.
#[test]
fn literal_names() {
    let source = r#""construc\x74or""#;
    let mut key = Node {
        kind: Kind::String,
        token: Span {
            start: 0,
            end: u32::try_from(source.len()).unwrap(),
        },
        ..Node::default()
    };
    assert!(static_name(source, key, "constructor").unwrap());
    key.kind = Kind::ComputedName;
    assert!(!static_name(source, key, "constructor").unwrap());
    key.kind = Kind::PropertyName;
    assert_eq!(
        static_name("", key, "constructor"),
        Err(jillclimb_parse_core::Error::InvalidState)
    );
}

/// Contextual prefixes match only unescaped keywords; only async forbids a newline.
#[test]
fn method_prefixes() {
    for (source, expected, key) in [
        ("async\nm", Method::Ordinary, "async"),
        ("async /*\n*/ m", Method::Ordinary, "async"),
        ("async *\n#x", Method::AsyncGenerator, "#x"),
        ("async [", Method::Async, "["),
        ("get\nm", Method::Getter, "m"),
        ("get\n*m", Method::Ordinary, "get"),
        ("set #x", Method::Setter, "#x"),
        ("set()", Method::Ordinary, "set"),
        ("*m", Method::Generator, "m"),
        (r"\u0067et m", Method::Ordinary, r"\u0067et"),
    ] {
        let mut cursor = Cursor::new(source, false);
        let mut reader = Reader::new(Context::default(), &mut cursor, &mut []);
        assert_eq!(method_prefix(&mut reader).unwrap(), expected, "{source}");
        assert_eq!(reader.peek().unwrap().raw, key, "{source}");
    }
}
