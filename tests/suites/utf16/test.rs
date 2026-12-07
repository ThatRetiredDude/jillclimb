#![cfg(test)]
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_utf16::{CodePoint, Writer};

/// Every code point, including surrogates and noncharacters, survives both directions.
#[test]
fn round_trip() {
    let mut buffer = [0; 2];
    for value in 0..=0x10_ffff {
        let point = CodePoint::new(value).unwrap();
        assert_eq!(point.value(), value);
        assert_eq!(point.scalar(), char::from_u32(value));
        let units = point.encode(&mut buffer);
        assert_eq!(units.len(), point.width());
        assert_eq!(CodePoint::at(units, 0), Some(point));
        assert_eq!(CodePoint::before(units, units.len()), Some(point));
    }
}

/// An interior index splits a pair. Adjacent lone surrogates remain distinct.
#[test]
fn interior_indices() {
    let units = [0xd800, 0xdbff, 0xdc00, 0xdfff, 0xd800];
    let forward = [0xd800, 0x10_fc00, 0xdc00, 0xdfff, 0xd800];
    let reverse = [0xd800, 0xdbff, 0x10_fc00, 0xdfff, 0xd800];
    for index in 0..units.len() {
        assert_eq!(
            CodePoint::at(&units, index).unwrap().value(),
            forward[index]
        );
        assert_eq!(
            CodePoint::before(&units, index + 1).unwrap().value(),
            reverse[index]
        );
    }
}

/// Invalid code points and offsets, including empty prefixes and suffixes, are rejected.
#[test]
fn boundaries() {
    assert_eq!(CodePoint::new(0x11_0000), None);
    assert_eq!(CodePoint::new(u32::MAX), None);
    assert_eq!(CodePoint::at(&[], 0), None);
    assert_eq!(CodePoint::before(&[], 0), None);
    let units = [0x20];
    assert_eq!(CodePoint::at(&units, 1), None);
    assert_eq!(CodePoint::at(&units, usize::MAX), None);
    assert_eq!(CodePoint::before(&units, 0), None);
    assert_eq!(CodePoint::before(&units, usize::MAX), None);
}

/// Short buffers cannot expose a lone high surrogate or a prefix of the
/// failed write. Exact fits count UTF-16 units instead of UTF-8 bytes.
#[test]
fn bounded_text() {
    let mut output = [0; 4];
    let mut writer = Writer::new(&mut output);
    writer.write_str("é").unwrap();
    assert!(writer.write_str("ab🦆").is_err());
    assert_eq!(writer.remaining(), 3);
    writer.write_str("🦆").unwrap();
    assert!(writer.write_char('🦆').is_err());
    writer.write_str("").unwrap();
    assert_eq!(writer.remaining(), 1);
    assert_eq!(output, [0x00e9, 0xd83e, 0xdd86, 0]);
}
