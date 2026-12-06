#![forbid(unsafe_code)]
#![cfg(test)]

use regexp_properties::{MAX_EXPRESSION_LEN, Property};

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
