#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use jillclimb_heap_test_host::ready;
use jillclimb_strings::{Search, Text, Trim};

const STEP: fn() -> Result<(), Infallible> = || Ok(());

/// Relative access applies to at only. Character access preserves both
/// halves of a pair, even when the index points inside it.
#[test]
fn code_units_and_code_points() {
    let text = Text::new(&[0xd800, 0xdc01]);
    assert_eq!(text.at(-1), Some(0xdc01));
    assert_eq!(text.at(-2), Some(0xd800));
    assert_eq!(text.at(-3), None);
    assert_eq!(text.at(i64::MIN), None);
    assert_eq!(text.at(i64::MAX), None);
    assert_eq!(text.char_at(-1), None);
    assert_eq!(text.char_at(0), Some(0xd800));
    assert_eq!(text.code_point_at(0), Some(0x1_0001));
    assert_eq!(text.code_point_at(1), Some(0xdc01));
    assert_eq!(text.code_point_at(2), None);
    assert_eq!(ready(text.is_well_formed(STEP)), Ok(true));
    assert_eq!(ready(Text::new(&[]).is_well_formed(STEP)), Ok(true));
    assert_eq!(ready(Text::new(&[0xd800]).is_well_formed(STEP)), Ok(false));
}

/// A negative relative offset, a clamped endpoint and a length have
/// different meanings. Reversed endpoints swap for substring only.
#[test]
fn slicing() {
    let text = Text::new(&[1, 2, 3, 4, 5]);
    assert_eq!(text.slice(4, 2), 4..4);
    assert_eq!(text.substring(4, 2), 2..4);
    assert_eq!(text.substr(4, 2), 4..5);
    assert_eq!(text.slice(-3, -1), 2..4);
    assert_eq!(text.substring(-3, -1), 0..0);
    assert_eq!(text.substr(-3, -1), 2..2);
    assert_eq!(text.slice(i64::MIN, i64::MAX), 0..5);
    assert_eq!(text.substring(i64::MAX, i64::MIN), 0..5);
    assert_eq!(text.substr(i64::MIN, i64::MAX), 0..5);
}

/// Search recognizes overlapping matches, empty needles, out-of-range
/// positions and surrogate halves. `lastIndexOf` limits the start of a match.
#[test]
fn search_positions() {
    let text = Text::new(&[0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800]);
    let needle = [0xd800, 0xdc00, 0xd800];
    assert_eq!(text.search(Search::IndexOf, &needle, 1, STEP), Ok(Some(2)));
    assert_eq!(
        text.search(Search::LastIndexOf, &needle, 1, STEP),
        Ok(Some(0))
    );
    assert_eq!(
        text.search(Search::LastIndexOf, &needle, 2, STEP),
        Ok(Some(2))
    );
    assert_eq!(
        text.search(Search::StartsWith, &[0xdc00], 1, STEP),
        Ok(Some(1))
    );
    assert_eq!(text.search(Search::StartsWith, &needle, 4, STEP), Ok(None));
    assert_eq!(text.search(Search::EndsWith, &needle, 4, STEP), Ok(None));
    assert_eq!(text.search(Search::EndsWith, &needle, 5, STEP), Ok(Some(2)));
    for mode in [
        Search::IndexOf,
        Search::LastIndexOf,
        Search::StartsWith,
        Search::EndsWith,
    ] {
        assert_eq!(text.search(mode, &[], i64::MIN, STEP), Ok(Some(0)));
        assert_eq!(text.search(mode, &[], i64::MAX, STEP), Ok(Some(5)));
        assert_eq!(text.search(mode, &[0; 6], 0, STEP), Ok(None));
    }
}

/// Trim stops at lone surrogates, NEL, Mongolian vowel separator and
/// zero-width space. It strips the byte order mark and line separators.
#[test]
fn trimming() {
    for middle in [0xd800, 0xdc00, 0x85, 0x180e, 0x200b] {
        let units = [0xfeff, 0x2028, middle, 0xa0, 0x2029];
        let text = Text::new(&units);
        assert_eq!(ready(text.trim(Trim::Both, STEP)), Ok(2..3));
        assert_eq!(ready(text.trim(Trim::Start, STEP)), Ok(2..5));
        assert_eq!(ready(text.trim(Trim::End, STEP)), Ok(0..3));
    }
    assert!(
        ready(Text::new(&[13, 10]).trim(Trim::Both, STEP))
            .unwrap()
            .is_empty()
    );
}

/// Refusal while trimming either edge returns the exact cause immediately.
/// A retry scans both edges and preserves the lone surrogate between them.
#[test]
fn retry_interrupted_trim() {
    #[derive(Debug, PartialEq)]
    struct RefusedAt(usize);

    let units = [0xfeff, 0xa0, 0xd800, 0x2009];
    let text = Text::new(&units);
    // Both scans stop at the surrogate, so they visit three and two units.
    for refuse_at in 1..=5 {
        let mut steps = 0;
        let result = ready(text.trim(Trim::Both, || {
            steps += 1;
            if steps == refuse_at {
                return Err(RefusedAt(steps));
            }
            Ok(())
        }));
        assert_eq!(result, Err(RefusedAt(refuse_at)));
        assert_eq!(steps, refuse_at);
    }
    let mut steps = 0;
    let range = ready(text.trim(Trim::Both, || {
        steps += 1;
        Ok::<_, Infallible>(())
    }))
    .unwrap();
    assert_eq!(steps, 5);
    assert_eq!(range, 2..3);
    assert_eq!(&units[range], &[0xd800]);
}

/// Expensive searches stop on the exact comparison that exceeds the
/// budget, including comparisons within each long common prefix.
#[test]
fn interruptible_work() {
    let text = Text::new(&[32; 100]);
    let mut needle = [32; 50];
    needle[49] = 0;
    for mode in [Search::IndexOf, Search::LastIndexOf] {
        let position = if mode == Search::IndexOf { 0 } else { 100 };
        let mut count = 0;
        assert_eq!(
            text.search(mode, &needle, position, || {
                count += 1;
                if count == 1001 { Err(count) } else { Ok(()) }
            }),
            Err(1001)
        );
        assert_eq!(count, 1001);
    }
    assert_eq!(
        ready(text.trim(Trim::End, || Err("cancelled"))),
        Err("cancelled")
    );
    assert_eq!(ready(text.is_well_formed(|| Err("fuel"))), Err("fuel"));
}

/// Each code-unit comparison costs one step, including failed candidates.
/// Empty needles and candidates that cannot fit cost nothing.
#[test]
fn comparison_counts() {
    let text = Text::new(&[1, 1, 1, 1, 2]);
    let needle: &[u16] = &[1, 1, 2];
    for (mode, needle, pos, result, work) in [
        (Search::IndexOf, needle, 0, Some(2), 9),
        (Search::LastIndexOf, needle, 1, None, 6),
        (Search::StartsWith, needle, 1, None, 3),
        (Search::EndsWith, needle, 5, Some(2), 3),
        (Search::IndexOf, &[], 1, Some(1), 0),
        (Search::IndexOf, needle, 3, None, 0),
    ] {
        let mut comparisons = 0;
        assert_eq!(
            text.search(mode, needle, pos, || {
                comparisons += 1;
                STEP()
            }),
            Ok(result)
        );
        assert_eq!(comparisons, work);
    }
}
