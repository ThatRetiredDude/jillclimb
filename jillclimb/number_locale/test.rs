#![cfg(test)]
#![forbid(unsafe_code)]

use number_locale::Locale;

/// Resolved names are unique, exact and have available base languages.
/// Untrusted spellings cannot select an alias or conceal a suffix.
#[test]
fn canonical() {
    let lookup = |name: &str| Locale::lookup(&name.encode_utf16().collect::<Vec<_>>());
    assert!(Locale::ALL.iter().map(|locale| locale.name()).is_sorted());
    for &locale in Locale::ALL {
        let name = locale.name();
        assert_eq!(lookup(name), Some(locale));
        assert_eq!(lookup(&name.to_uppercase()), None);
        assert_eq!(lookup(&format!("{name}-u-nu-latn")), None);
        if let Some((language, _)) = name.split_once('-') {
            assert!(lookup(language).is_some());
        }
    }
    assert_eq!(lookup(""), None);
    assert_eq!(lookup("eng"), None);
    assert_eq!(Locale::lookup(&[0x65, 0xd800]), None);
    assert_eq!(Locale::lookup(&vec![0x65; 65_536]), None);
}
