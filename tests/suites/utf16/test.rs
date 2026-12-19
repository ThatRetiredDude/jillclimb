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
        let (first, second) = point.units();
        assert!(units.iter().copied().eq([first].into_iter().chain(second)));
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

/// Only surrogate-mode source maps marker scalars back to lone code units.
#[test]
fn surrogate_markers() {
    use jillclimb_utf16::SourceEncoding;
    for unit in 0xd800..=0xdfff {
        let marker = SourceEncoding::marker(unit).unwrap();
        let decoded = SourceEncoding::Surrogates.point(marker);
        assert_eq!(decoded.units(), (unit, None));
        assert_eq!(decoded.scalar(), None);
        assert_eq!(SourceEncoding::Utf8.point(marker).scalar(), Some(marker));
    }
}

/// Composition cannot change width or cross into intervening characters.
#[test]
fn retained_point() {
    use jillclimb_utf16::PointWriter;

    let mut buffer = [0; 3];
    let mut tail = buffer.as_mut_slice();
    let mut writer = PointWriter::new(&mut tail);
    let mut pair = writer.append('\u{105d2}'.into()).unwrap();
    assert!(writer.append('\u{105d2}'.into()).is_none());
    let mut single = writer.append('\u{327}'.into()).unwrap();
    assert!(tail.is_empty());
    assert!(pair.replace('A').is_none());
    assert!(single.replace('\u{105d2}').is_none());
    pair.replace('\u{105c9}').unwrap();
    assert!(buffer.into_iter().eq("\u{105c9}\u{327}".encode_utf16()));
}

/// An incomplete scatter cannot advance the cursor. Retry may fill
/// groups in either order without reaching the retained starter.
#[test]
fn grouped_write() {
    let mut buffer = [9; 5];
    let mut tail = &mut buffer[..];
    let mut out = jillclimb_utf16::PointWriter::new(&mut tail);
    let mut starter = out.append('A'.into()).unwrap();
    for commit in [false, true] {
        let mut groups = out.groups::<2>();
        groups.reserve(0, 2).unwrap();
        groups.reserve(1, 1).unwrap();
        assert!(groups.reserve(0, 1).is_none());
        assert!(groups.reserve(1, usize::MAX).is_none());
        assert!(groups.reserve(2, 0).is_none());
        assert!(groups.append(1, '🜁'.into()).is_none());
        groups.append(1, 'x'.into()).unwrap();
        if commit {
            assert!(groups.commit().is_none());
        }
    }
    let mut groups = out.groups::<2>();
    groups.reserve(0, 2).unwrap();
    groups.reserve(1, 1).unwrap();
    groups.append(1, 'z'.into()).unwrap();
    groups.append(0, '🜁'.into()).unwrap();
    assert!(groups.append(0, 'y'.into()).is_none());
    groups.commit().unwrap();
    starter.replace('Å').unwrap();
    assert_eq!(tail, [9]);
    assert_eq!(String::from_utf16(&buffer[..4]).unwrap(), "Å🜁z");
}
