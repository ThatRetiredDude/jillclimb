#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_regexp_properties::{MAX_EXPRESSION_LEN, MAX_SEQUENCE_UNITS, Property};

/// Aliases are interchangeable, but general category and binary property remain distinct.
#[test]
fn aliases() {
    for (name, alias) in [
        ("gc=Letter", "L"),
        ("General_Category=Decimal_Number", "digit"),
        ("sc=Coptic", "Script=Qaac"),
        ("Script_Extensions=Inherited", "scx=Qaai"),
        ("White_Space", "space"),
        ("Changes_When_NFKC_Casefolded", "CWKCF"),
    ] {
        assert!(name.len() <= MAX_EXPRESSION_LEN);
        let property = Property::parse(name).unwrap();
        assert!(!property.may_contain_strings());
        assert_eq!(property, Property::parse(alias).unwrap());
    }
    assert_ne!(
        Property::parse("Lowercase"),
        Property::parse("Lowercase_Letter")
    );
    assert!(Property::parse("RGI_Emoji").unwrap().may_contain_strings());
    assert!(!Property::parse("Emoji").unwrap().may_contain_strings());
}

/// `ECMAScript` prohibits loose matching, nonstandard properties and lone script names.
#[test]
fn invalid_expressions() {
    for name in [
        "",
        "aScIi",
        "Script=latin",
        "Latin",
        " sc=Latn",
        "scx=Old Persian",
        "sc=Old-Persian",
        "sc=OldPersian",
        "gc=IsLetter",
        "XIDS=Yes",
        "gc=Alpha",
        "Block=ASCII",
        "WSpace",
        "Script=",
        "=Lu",
        "gc=L=L",
        "Lu\0",
        "ℒ",
    ] {
        assert_eq!(Property::parse(name), None, "{name}");
    }
    assert_eq!(Property::parse(&"L".repeat(MAX_EXPRESSION_LEN + 1)), None);
}

/// Implicit unassigned points, explicit ranges and lone surrogates all participate
/// in general categories. Only Unicode code points belong to Any.
#[test]
fn code_points() {
    for (name, member, outside) in [
        ("Any", 0x10_ffff, 0x11_0000),
        ("ASCII", 127, 128),
        ("Assigned", 0xd800, 0x10_ffff),
        ("Cs", 0xdfff, 0xe000),
        ("Other", 0x10_fffd, 0x1_f600),
        ("Cn", 0x0378, 0x0377),
        ("Lo", 0x4e01, 0x61),
        ("L", 0x4e01, 0x31),
        ("LC", 0x01c5, 0x4e01),
        ("Bidi_M", 0x28, 0x41),
        ("CWKCF", 0x00a0, 0x0020),
        ("Lowercase", 0x00aa, 0x0041),
        ("Lowercase_Letter", 0x0061, 0x00aa),
        ("space", 0x0085, 0xfeff),
        ("Emoji", 0x31, 0x41),
        ("Basic_Emoji", 0x1_f600, 0x31),
        ("RGI_Emoji", 0x1_f600, 0x31),
    ] {
        let property = Property::parse(name).unwrap();
        assert!(property.contains(member), "{name} U+{member:04X}");
        assert!(!property.contains(outside), "{name} U+{outside:04X}");
        assert!(!property.contains(u32::MAX));
    }
}

/// Script extensions replace Common at U+30FC, and otherwise default to Script.
#[test]
fn scripts() {
    for name in ["sc=Common", "scx=Hiragana", "scx=Katakana"] {
        assert!(Property::parse(name).unwrap().contains(0x30fc));
    }
    for name in ["scx=Common", "sc=Hiragana", "sc=Katakana"] {
        assert!(!Property::parse(name).unwrap().contains(0x30fc));
    }
    for prefix in ["sc=", "scx="] {
        assert!(
            Property::parse(&format!("{prefix}Latin"))
                .unwrap()
                .contains(0x41)
        );
        assert!(
            Property::parse(&format!("{prefix}Unknown"))
                .unwrap()
                .contains(0xd900)
        );
    }
}

/// RGI includes every constituent property. Multi-code-point strings must
/// match the entire sequence of UTF-16 units without accepting extra units.
#[test]
fn sequences() {
    let rgi = Property::parse("RGI_Emoji").unwrap();
    let emoji = Property::parse("Emoji").unwrap();
    for (name, text) in [
        ("Basic_Emoji", "\u{a9}\u{fe0f}"),
        ("Emoji_Keycap_Sequence", "7\u{fe0f}\u{20e3}"),
        ("RGI_Emoji_Modifier_Sequence", "👍🏽"),
        ("RGI_Emoji_Flag_Sequence", "🇯🇵"),
        (
            "RGI_Emoji_Tag_Sequence",
            "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
        ),
        ("RGI_Emoji_ZWJ_Sequence", "👩\u{200d}❤\u{fe0f}\u{200d}👨"),
    ] {
        let property = Property::parse(name).unwrap();
        assert!(property.may_contain_strings());
        let mut units: Vec<_> = text.encode_utf16().collect();
        assert!(units.len() <= MAX_SEQUENCE_UNITS);
        assert!(property.contains_sequence(&units, false), "{name}");
        assert!(rgi.contains_sequence(&units, true));
        assert!(!emoji.contains_sequence(&units, true));
        units.push(0);
        assert!(!rgi.contains_sequence(&units, false));
    }
    for invalid in [
        &[][..],
        &[0xd83d, 0xde00],
        &[0xd800, 0xfe0f],
        &[0; MAX_SEQUENCE_UNITS + 1],
    ] {
        assert!(!rgi.contains_sequence(invalid, true));
    }
}

/// The lowercase circled M with a variation selector is a folded match only.
#[test]
fn folded_sequence() {
    for name in ["Basic_Emoji", "RGI_Emoji"] {
        let property = Property::parse(name).unwrap();
        assert!(property.contains_sequence(&[0x24c2, 0xfe0f], false));
        assert!(property.contains_sequence(&[0x24dc, 0xfe0f], true));
        assert!(!property.contains_sequence(&[0x24dc, 0xfe0f], false));
    }
    let keycap = Property::parse("Emoji_Keycap_Sequence").unwrap();
    assert!(!keycap.contains_sequence(&[0x24dc, 0xfe0f], true));
}
