#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_number_locale::Locale;
use jillclimb_numbering_system::System;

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

/// Every resolved name has an exact bounded spelling. A short buffer
/// rejects the whole write and a longer buffer retains its unused suffix.
#[test]
fn resolved_names() {
    let mut longest = 0;
    for &locale in Locale::ALL {
        let systems = jillclimb_numbering_system::available().map(|name| {
            assert!(name.is_ascii() && name.len() <= System::WIDTH);
            Some(System::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap())
        });
        assert!(locale.name().is_ascii());
        for extension in std::iter::once(None).chain(systems) {
            let mut expected = locale.name().to_owned();
            if let Some(system) = extension {
                expected.push_str("-u-nu-");
                expected.push_str(system.name());
            }
            let expected = expected.encode_utf16().collect::<Vec<_>>();
            let size = expected.len();
            longest = longest.max(size);
            assert_eq!(locale.units(extension).collect::<Vec<_>>(), expected);
            let mut out = [0xffff; Locale::WIDTH + 1];
            assert_eq!(locale.spell(extension, &mut out[..size - 1]), None);
            assert!(out.iter().all(|&v| v == 0xffff));
            assert_eq!(
                locale.spell(extension, &mut out[..size]),
                Some(expected.as_slice())
            );
            assert_eq!(locale.spell(extension, &mut out), Some(expected.as_slice()));
            assert!(out[size..].iter().all(|&v| v == 0xffff));
        }
    }
    assert_eq!(longest, Locale::WIDTH);
}
