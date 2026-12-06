//! Service matching on canonical primary languages and extended requests.
#![cfg(test)]
#![forbid(unsafe_code)]

use intl_available::Available;

/// Regional and Unicode subtags must not hide an available language.
/// Matching a primary language must agree with matching the full tag.
#[test]
fn matching() {
    for service in [Available::English, Available::Number, Available::Plural] {
        for (primary, supported) in [
            ("en", true),
            ("qaa", false),
            ("england", false),
            ("zzzzzzzz", false),
        ] {
            let mut language = [0; 8];
            language[..primary.len()].copy_from_slice(primary.as_bytes());
            assert_eq!(service.supports(language), supported);
            for tail in ["", "-GB", "-Latn-US", "-u-nu-arab-x-private"] {
                let tag: Vec<_> = format!("{primary}{tail}").encode_utf16().collect();
                assert_eq!(service.matches(&tag), supported);
            }
        }
    }
}
