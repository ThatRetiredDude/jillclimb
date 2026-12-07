//! Exhaust the simple decimal mappings and their output width boundaries.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_numbering_system::{System, available};

/// Every system round-trips and can encode exactly ten different digits.
#[test]
fn mappings() {
    assert_eq!(available().len(), 78);
    assert!(available().is_sorted());
    for name in available() {
        let tag: Vec<_> = name.to_ascii_uppercase().encode_utf16().collect();
        let system = System::parse(&tag).unwrap();
        assert_eq!(system.name(), name);
        assert_eq!(system.locale(), format!("en-u-nu-{name}"));
        let digits: String = (0..10).map(|n| system.digit(n).unwrap()).collect();
        assert_eq!(system.digit(10), None);
        assert_eq!(system.digit(255), None);
        let mut buffer = vec![0; digits.len()];
        assert_eq!(
            system.write(b"0123456789", &mut buffer),
            Some(digits.as_str())
        );
        let width = buffer.len();
        assert_eq!(system.write(b"0123456789", &mut buffer[..width - 1]), None);
        for (count, c) in digits.chars().enumerate() {
            assert!(!digits.chars().take(count).any(|previous| previous == c));
        }
    }
}

/// Include non-contiguous Han digits and supplementary mathematical forms.
/// Unknown names and non-decimal input cannot select an arbitrary character.
#[test]
fn exceptional_mappings() {
    let mut bytes = [0; 40];
    assert_eq!(
        System::Hanidec.write(b"01493", &mut bytes),
        Some("〇一四九三")
    );
    assert_eq!(System::Mathbold.write(b"078", &mut bytes), Some("𝟎𝟕𝟖"));
    assert_eq!(System::Latn.write(b"1a", &mut bytes), None);
    assert_eq!(System::Arab.write(b"-1", &mut bytes), None);
    assert_eq!(System::parse(&b"native".map(u16::from)), None);
    assert_eq!(System::parse(&[0xd800]), None);
    assert_eq!(System::parse(&[0; 9]), None);
    assert_eq!(System::default(), System::Latn);
}
