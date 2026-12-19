#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_segment::{Granularity, Segment, Segmenter};

fn collect(input: &[u16], granularity: Granularity) -> Vec<Segment> {
    let mut cursor = Segmenter::new(granularity).scan(input);
    let mut result = Vec::new();
    let mut reads = 0;
    while let Some(segment) = cursor
        .next_segment(|| {
            reads += 1;
            Ok::<_, ()>(())
        })
        .unwrap()
    {
        assert!(segment.start() < segment.end());
        assert_eq!(
            segment.is_word_like().is_some(),
            granularity == Granularity::Word
        );
        assert_eq!(cursor.position(), segment.end());
        result.push(segment);
    }
    assert_eq!(cursor.position(), input.len());
    assert!(reads <= input.len() * 3);
    result
}

fn check(granularity: Granularity, parts: &[&str]) -> Vec<Segment> {
    let input: Vec<_> = parts.concat().encode_utf16().collect();
    let segments = collect(&input, granularity);
    assert_eq!(parts.len(), segments.len());
    let mut index = 0;
    for (part, segment) in parts.iter().zip(&segments) {
        assert_eq!(segment.start(), index);
        index += part.encode_utf16().count();
        assert_eq!(segment.end(), index);
    }
    segments
}

/// Indic linkers, emoji joiners and regional indicator pairs use independent contexts.
#[test]
fn extended_graphemes() {
    check(
        Granularity::Grapheme,
        &[
            "\u{94d}",
            "\u{915}\u{94d}\u{915}",
            "👩🏽\u{200d}🚀",
            "🇦🇧",
            "🇨🇩",
            "🇪",
            "\r\n",
            "\u{301}",
            "a\u{301}",
        ],
    );
}

/// Lone surrogates remain separate code points while paired surrogates take two units.
#[test]
fn arbitrary_utf16() {
    let input = [0xd800, 0xd800, 0xdc00, 0xdc00, 0x301];
    let result = collect(&input, Granularity::Grapheme);
    assert_eq!(
        result.into_iter().map(Segment::end).collect::<Vec<_>>(),
        [1, 3, 5]
    );
    assert!(collect(&[], Granularity::Word).is_empty());
}

/// Word rules see ignored characters in adjacent-space tests and skip them around punctuation.
#[test]
fn significant_word_neighbors() {
    let words = check(
        Granularity::Word,
        &["we'\u{301}ll", " \u{301}", " ", "3,400.75", "!", "中", "🇦🇧"],
    );
    let flags: Vec<_> = words
        .into_iter()
        .map(|word| word.is_word_like().unwrap())
        .collect();
    assert_eq!(flags, [true, false, false, true, false, true, false]);
}

/// Sentence terminators retain context through close punctuation, spaces and ignored characters.
#[test]
fn sentence_context() {
    check(
        Granularity::Sentence,
        &[
            "Ab.Cd. 123 lowercase!\u{301}) ",
            "What?!\r\n",
            "\u{301}Done.",
        ],
    );
}

/// Lookahead over long runs of punctuation and ignored characters has linear total cost.
#[test]
fn linear_lookahead() {
    let suffix = "\u{301}".repeat(8192);
    check(Granularity::Word, &[&format!("a'{suffix}b")]);
    let suffix = ")".repeat(8192);
    check(
        Granularity::Sentence,
        &[&format!("Hi.{suffix} 0{suffix}yes!")],
    );
}

/// Failure on any read, even lookahead, preserves the exact cursor and returns the host error.
#[test]
fn cancellation_preserves_position() {
    let input: Vec<_> = "Hi. )0yes! 🇦🇧 a'\u{301}b".encode_utf16().collect();
    for granularity in [
        Granularity::Grapheme,
        Granularity::Word,
        Granularity::Sentence,
    ] {
        let mut cursor = Segmenter::new(granularity).scan(&input);
        while cursor.position() < input.len() {
            let mut expected = cursor;
            let mut reads = 0;
            let part = expected.next_segment(|| {
                reads += 1;
                Ok::<_, usize>(())
            });
            assert!(reads > 0);
            assert!(matches!(part, Ok(Some(_))));
            for stop in 0..reads {
                let mut probe = cursor;
                let mut remaining = stop;
                let stopped = probe.next_segment(|| {
                    if remaining == 0 {
                        return Err(stop);
                    }
                    remaining -= 1;
                    Ok(())
                });
                assert_eq!(stopped, Err(stop));
                assert_eq!(probe, cursor);
                assert_eq!(probe.next_segment(|| Ok(())), part);
                assert_eq!(probe, expected);
            }
            cursor = expected;
        }
    }
}

/// Restoring any actual boundary reproduces the complete cursor, including
/// lookbehind context. Interior indices and out-of-range indices are invalid.
#[test]
fn restore() {
    let input: Vec<_> = "🇦🇧🇨🇩a\u{301}1.2! Test.".encode_utf16().collect();
    let step = || Ok::<_, ()>(());
    for name in ["grapheme", "word", "sentence"] {
        let name: Vec<_> = name.encode_utf16().collect();
        let kind = Granularity::parse(&name).unwrap();
        let mut cursor = Segmenter::new(kind).scan(&input);
        for offset in 0..=input.len() {
            let restored = Segmenter::new(kind)
                .scan(&input)
                .at_boundary(offset, step)
                .unwrap();
            if cursor.position() == offset {
                assert_eq!(restored, Some(cursor));
                cursor.next_segment(step).unwrap();
            } else {
                assert_eq!(restored, None);
            }
        }
        assert_eq!(
            Segmenter::new(kind).scan(&[]).at_boundary(0, step).unwrap(),
            Some(Segmenter::new(kind).scan(&[]))
        );
        assert_eq!(
            Segmenter::new(kind)
                .scan(&input)
                .at_boundary(usize::MAX, step)
                .unwrap(),
            None
        );
        let mut remaining = 3;
        let error = Segmenter::new(kind)
            .scan(&input)
            .at_boundary(input.len(), || {
                if remaining == 0 {
                    return Err("stop");
                }
                remaining -= 1;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error, "stop");
    }
    assert_eq!(Granularity::parse(&b"Word".map(u16::from)), None);
}

/// Japanese word boundaries retain WB4 lookbehind and emoji joining.
/// A saved offset must be a boundary under the selected locale.
#[test]
fn japanese_boundaries() {
    let words = [
        "\u{16fe4}日\u{2060}々'b",
        "\n",
        "\u{16fe4}字",
        "ひ\u{16fe4}ら",
        "\n",
        "\u{301}",
        "ひ\u{200d}ら\u{200d}💡",
    ];
    let input: Vec<_> = words.concat().encode_utf16().collect();
    let step = || Ok::<_, ()>(());
    let ja = Segmenter::from_slots(&b"ja".map(u16::from), &b"word".map(u16::from))
        .unwrap()
        .scan(&input);
    let mut cursor = ja;
    for word in words {
        let start = cursor.position();
        assert_eq!(ja.at_boundary(start, step).unwrap(), Some(cursor));
        let end = start + word.encode_utf16().count();
        assert_eq!(cursor.next_segment(step).unwrap().unwrap().end(), end);
        for index in start + 1..end {
            assert!(ja.at_boundary(index, step).unwrap().is_none());
        }
    }
    assert_eq!(cursor.position(), input.len());
    assert_eq!(cursor.next_segment(step).unwrap(), None);
}

/// A boundary after ASCII cannot be reused inside a pair in another scan.
#[test]
fn independent_inputs() {
    let step = || Ok::<_, ()>(());
    let profile = Segmenter::new(Granularity::Grapheme);
    let mut ascii = profile.scan(&[65, 66]);
    let pair = profile.scan(&[0xd83d, 0xde00]);
    let end = ascii.next_segment(step).unwrap().unwrap().end();
    assert_eq!(end, 1);
    assert_eq!(ascii.at_boundary(end, step).unwrap(), Some(ascii));
    assert!(pair.at_boundary(end, step).unwrap().is_none());
    assert!(pair.at_boundary(2, step).unwrap().is_some());
}
