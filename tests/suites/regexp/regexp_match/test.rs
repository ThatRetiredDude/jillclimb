#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::ops::Range;

use jillclimb_regexp::{Error, Flags, Pattern, Slot, capacity, parse};
use jillclimb_regexp_match::{Frame, InvalidCapture, Matcher, Outcome, Progress, Work, advance_in};

const UNMETERED: fn() -> Result<(), Infallible> = || Ok(());

type Captures = Option<Vec<Option<Range<usize>>>>;

#[derive(Debug, Eq, PartialEq)]
struct Cancelled;

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn pattern<'a>(text: &str, flags: &str, slots: &'a mut Vec<Slot>) -> Pattern<'a> {
    let source = units(text);
    let flags = Flags::parse(&units(flags)).unwrap();
    slots.resize(capacity(source.len()).unwrap(), Slot::default());
    parse(&source, flags, slots, UNMETERED).unwrap()
}

fn run(pattern: Pattern<'_>, subject: &[u16], last: usize, room: usize) -> (Captures, usize) {
    let mut matcher = Matcher::new(pattern, subject, last);
    let mut stack = vec![Frame::default(); room];
    let mut charged = 0;
    let mut step = || {
        charged += 1;
        assert!(charged < 1_000_000);
        UNMETERED()
    };
    loop {
        match matcher.run(&mut stack, &mut step).unwrap() {
            Outcome::NoMatch => return (None, charged),
            Outcome::Matched(found) => {
                let mut result = Vec::new();
                for i in 0..=pattern.captures() {
                    result.push(found.capture(i).unwrap());
                }
                assert_eq!(found.capture(u32::MAX).unwrap(), None);
                return (Some(result), charged);
            }
            Outcome::NeedSpace(n) => {
                assert!(n.need(stack.len()).unwrap() > stack.len());
                stack.resize(n.need(stack.len()).unwrap(), Frame::default());
            }
        }
    }
}

fn exec(source: &str, flags: &str, input: &str, last: usize) -> Captures {
    let mut slots = Vec::new();
    let re = pattern(source, flags, &mut slots);
    run(re, &units(input), last, 0).0
}

fn whole(source: &str, flags: &str, input: &str) -> Option<Range<usize>> {
    exec(source, flags, input, 0)?.remove(0)
}

/// A mandatory leading start assertion rules out retries at every later position.
#[test]
fn anchored_miss() {
    let mut slots = Vec::new();
    let re = pattern("(^ab|xy)", "", &mut slots);
    assert_eq!(run(re, &units("xxy"), 0, 0).0.unwrap()[0], Some(1..3));
    let re = pattern("(^ab)", "", &mut slots);
    let short = run(re, &units("x"), 0, 0);
    assert_eq!(short.0, None);
    assert_eq!(run(re, &units("xababababab"), 0, 0), short);
    assert_eq!(whole("(?m:^ab)", "", "x\nab"), Some(2..4));
    assert_eq!(whole("(^z)?ab", "", "xab"), Some(1..3));
    assert_eq!(whole("(?<=^x)ab", "", "xab"), Some(1..3));
}

/// Exact one-unit searches meter each visited unit and honor lastIndex.
/// Sticky, case-folded and Unicode patterns retain their distinct semantics.
#[test]
fn exact_unit_search() {
    let mut slots = Vec::new();
    let re = pattern(r"\n", "g", &mut slots);
    let input = units("a\nbc\nd");
    assert_eq!(run(re, &input, 2, 0), (Some(vec![Some(4..5)]), 4));
    assert_eq!(run(re, &input, 5, 0), (None, 2));
    assert_eq!(run(re, &input, usize::MAX, 0), (None, 1));
    let mut matcher = Matcher::new(re, &input, 2);
    let mut remaining = 3usize;
    let result = matcher.run(&mut [], || {
        remaining = remaining.checked_sub(1).ok_or(Cancelled)?;
        Ok(())
    });
    assert!(matches!(result, Err(Error::Work(Cancelled))));
    assert_eq!(exec(r"\n", "y", "a\n", 0), None);
    assert_eq!(whole("(?i:b)", "", "B"), Some(0..1));
    assert_eq!(whole(r"\uDC00", "", "𐀀"), Some(1..2));
    assert_eq!(whole(r"\uDC00", "u", "𐀀"), None);
}

/// Alternatives are left-biased, even when the chosen branch consumes less text.
#[test]
fn alternatives() {
    assert_eq!(whole("a|ab", "", "abc"), Some(0..1));
    assert_eq!(whole("ab|a", "", "a"), Some(0..1));
    assert_eq!(whole("a|", "", "b"), Some(0..0));
    assert_eq!(
        exec("((a)|(ab))((c)|(bc))", "", "abc", 0),
        Some(vec![
            Some(0..3),
            Some(0..1),
            Some(0..1),
            None,
            Some(1..3),
            None,
            Some(1..3)
        ])
    );
}

/// Repetition clears nested captures and restores them when an iteration is undone.
#[test]
fn repetitions() {
    assert_eq!(whole("a[b-z]{2,4}", "", "abcdef"), Some(0..5));
    assert_eq!(whole("a[b-z]{2,4}?", "", "abcdef"), Some(0..3));
    assert_eq!(whole("a+?b", "", "aaab"), Some(0..4));
    assert_eq!(
        exec("(a|(b))+c", "", "bac", 0),
        Some(vec![Some(0..3), Some(1..2), None])
    );
    assert_eq!(
        exec("(a|(b))+a", "", "ba", 0),
        Some(vec![Some(0..2), Some(0..1), Some(0..1)])
    );
}

/// Zero-width iterations may satisfy the minimum but never extend an optional repetition.
#[test]
fn empty_iterations() {
    assert_eq!(exec("()*", "", "", 0), Some(vec![Some(0..0), None]));
    assert_eq!(exec("()+", "", "", 0), Some(vec![Some(0..0), Some(0..0)]));
    assert_eq!(exec("(){3}", "", "", 0), Some(vec![Some(0..0), Some(0..0)]));
    assert_eq!(whole("(|x)*", "", "xx"), Some(0..2));
    assert_eq!(whole("a{0,0}", "", "abc"), Some(0..0));
}

/// Assertions commit the first successful branch and restore the outer cursor.
/// Their captures are still subject to rollback by an outer alternative.
#[test]
fn assertions() {
    assert_eq!(
        exec(r"(?=(a+))a*b\1", "", "baaabac", 0),
        Some(vec![Some(3..6), Some(3..4)])
    );
    assert_eq!(
        exec(r"(?=(a|ab))x|\1b", "", "ab", 0),
        Some(vec![Some(1..2), None])
    );
    assert_eq!(
        exec(r"(?!(a)b)a\1", "", "ac", 0),
        Some(vec![Some(0..1), None])
    );
    assert_eq!(
        exec("(?<=([ab]+)([bc]+))$", "", "abc", 0),
        Some(vec![Some(3..3), Some(0..1), Some(1..3)])
    );
    assert_eq!(
        exec(r"(?<=\1(ab))c", "", "ababc", 0),
        Some(vec![Some(4..5), Some(2..4)])
    );
    assert_eq!(whole("(?<!b)a(?=(?<=a)c)", "", "bacac"), Some(3..4));
}

/// Unmatched backreferences consume nothing, and participating duplicate names
/// refer to the active alternative.
#[test]
fn references() {
    assert_eq!(whole(r"(a)?b\1", "", "b"), Some(0..1));
    assert_eq!(whole(r"\1(a)", "", "a"), Some(0..1));
    assert_eq!(whole(r"(?<x>ab)\k<x>", "i", "aaBAB"), Some(1..5));
    assert_eq!(
        exec(r"(?:(?<x>a)|(?<x>b))+\k<x>", "", "abb", 0),
        Some(vec![Some(0..3), None, Some(1..2)])
    );
}

/// Only global or sticky patterns take a starting index. Sticky never scans.
#[test]
fn starting_position() {
    assert_eq!(exec("a", "", "aba", usize::MAX), Some(vec![Some(0..1)]));
    assert_eq!(exec("a", "g", "aba", 1), Some(vec![Some(2..3)]));
    assert_eq!(exec("a", "gy", "aba", 1), None);
    assert_eq!(exec("$", "y", "aba", 3), Some(vec![Some(3..3)]));
    assert_eq!(exec("", "g", "aba", usize::MAX), None);
}

/// Without Unicode flags, surrogate halves match independently. With them,
/// boundaries and capture indices remain offsets into the original UTF-16.
#[test]
fn surrogate_units() {
    assert_eq!(whole(".", "", "🪺"), Some(0..1));
    assert_eq!(whole(".", "u", "🪺"), Some(0..2));
    assert_eq!(
        exec("(.)", "uy", "🪺", 1),
        Some(vec![Some(0..2), Some(0..2)])
    );
    assert_eq!(
        exec("(?<=(.))x", "v", "🪺x", 0),
        Some(vec![Some(2..3), Some(0..2)])
    );
    let mut slots = Vec::new();
    let re = pattern(r"(\uD800)\1", "u", &mut slots);
    assert_eq!(
        run(re, &[0xd800, 0xd800], 0, 0).0,
        Some(vec![Some(0..2), Some(0..1)])
    );
    assert_eq!(run(re, &[0xd800, 0xdc00], 0, 0).0, None);
}

/// Line terminators, word boundaries and inline modifiers use local flags.
#[test]
fn local_flags() {
    assert_eq!(whole("(?m:^abc$)", "", "z\u{2028}abc\r"), Some(2..5));
    assert_eq!(whole("abc$", "", "abc\n"), None);
    assert_eq!(whole("(?s:.)", "", "\u{2029}"), Some(0..1));
    assert_eq!(whole("(?i:a)(?-i:B)", "i", "AbAB"), Some(2..4));
    assert_eq!(whole(r"\b\w+\b", "iu", "Kſ"), Some(0..2));
    assert_eq!(whole(r"\B\W+\B", "i", "Kſ"), Some(0..2));
    assert_eq!(whole(r"[\s\d]{3}", "", "1\u{feff}\n"), Some(0..3));
    assert_eq!(whole(r"\s", "", "\u{0085}"), None);
}

/// Unicode and legacy case folding differ. Property negation changes order
/// relative to folding between u and v.
#[test]
fn folding() {
    assert_eq!(whole("[a-z]", "iu", "ſ"), Some(0..1));
    assert_eq!(whole("[a-z]", "i", "ſ"), None);
    assert_eq!(whole(r"(k)\1", "iu", "Kk"), Some(0..2));
    assert_eq!(whole(r"\P{Lowercase_Letter}", "iu", "a"), Some(0..1));
    assert_eq!(whole(r"\P{Lowercase_Letter}", "iv", "a"), None);
    assert_eq!(whole(r"[^\p{Lowercase_Letter}]", "iu", "A"), None);
    assert_eq!(whole(r"[[a-z]--[k]]", "iv", "K"), None);
}

/// Unicode set strings use longest-first ordering, retain shorter alternatives,
/// and compare complete spans in both directions, including the empty string.
#[test]
fn sets() {
    assert_eq!(whole(r"[\q{a|ab|}]", "v", "ab"), Some(0..2));
    assert_eq!(whole(r"[\q{ab|a}]b", "v", "ab"), Some(0..2));
    assert_eq!(whole(r"[\q{x|}]", "v", "z"), Some(0..0));
    assert_eq!(whole(r"[\q{a|ab}--\q{a}]", "v", "a"), None);
    assert_eq!(whole(r"[\q{Ks}&&\q{kſ}]", "iv", "Ks"), Some(0..2));
    assert_eq!(
        exec(r"(?<=([\q{b|ab}]))$", "v", "ab", 0),
        Some(vec![Some(2..2), Some(0..2)])
    );
    assert_eq!(whole(r"\p{RGI_Emoji_Flag_Sequence}", "v", "🇺🇸"), Some(0..4));
    assert_eq!(
        whole(r"(?<=\p{RGI_Emoji_Flag_Sequence})$", "v", "🇺🇸"),
        Some(4..4)
    );
    assert_eq!(whole(r"[\q{🪺x}--\q{🪺y}]", "v", "🪺x"), Some(0..3));
}

/// Resuming after every frame request preserves results and work accounting.
#[test]
fn storage_growth() {
    let mut slots = Vec::new();
    let re = pattern(r"((?=(a+))[\q{a|aa}]|b)+a$", "v", &mut slots);
    let input = units("aabaa");
    let ample = run(re, &input, 0, 256);
    assert!(ample.0.is_some());
    assert_eq!(run(re, &input, 0, 0), ample);
    let mut matcher = Matcher::new(re, &input, 0);
    assert!(matches!(
        matcher.run(&mut [], UNMETERED),
        Ok(Outcome::NeedSpace(need)) if need.need(0) == Some(2)
    ));
    assert!(matches!(
        matcher.run(&mut [Frame::default()], UNMETERED),
        Err(Error::Capacity)
    ));
}

/// Meter refusal is terminal even during exponential backtracking. No partial
/// match escapes, and a later independent search can reuse the same pattern.
#[test]
fn interrupted() {
    let mut slots = Vec::new();
    let re = pattern("(a+)+$", "", &mut slots);
    let input = units("aaaaaaaaaaaaaaaaaaaaaab");
    let mut scratch = vec![Frame::default(); 256];
    for limit in [0, 1, 3000] {
        let mut remaining = limit;
        let mut matcher = Matcher::new(re, &input, 0);
        let result = matcher.run(&mut scratch, || {
            if remaining == 0 {
                return Err(Cancelled);
            }
            remaining -= 1;
            Ok(())
        });
        assert!(matches!(result, Err(Error::Work(Cancelled))));
        assert_eq!(remaining, 0);
        assert!(matches!(
            matcher.run(&mut scratch, UNMETERED),
            Err(Error::InvalidState)
        ));
    }
    assert!(run(re, &units("aa"), 0, 0).0.is_some());
}

/// Deeply nested lookarounds and sets use explicit frames even with a small native stack.
#[test]
fn deep_nesting() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!("{}a{}", "(?=".repeat(4000), ")".repeat(4000));
            assert_eq!(whole(&source, "", "a"), Some(0..0));
            let source = format!("{}a{}", "[^".repeat(4000), "]".repeat(4000));
            assert_eq!(whole(&source, "v", "a"), Some(0..1));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Reduced differential cases. `AdvanceStringIndex` skips whole pairs, and
/// `CompileAtom` matches folded singleton and backward string alternatives.
#[test]
fn unicode_regressions() {
    assert_eq!(whole("(?!.)", "u", "😀"), Some(2..2));
    assert_eq!(whole(r"[\q{a}]", "iv", "A"), Some(0..1));
    assert_eq!(
        exec(r"(?<=([\q{ab|}]))", "v", "", 0),
        Some(vec![Some(0..0), Some(0..0)])
    );
    assert_eq!(whole(r"(?<=([\q{ab}]))\1", "v", "ab"), None);
}

/// Unicode sets fold both property operands before complementing. Long s
/// and Kelvin sign have ASCII canonical equivalents.
#[test]
fn folded_ascii_property() {
    for input in ["ſ", "K"] {
        assert_eq!(whole(r"^\p{ASCII}$", "iv", input), Some(0..1));
        assert_eq!(whole(r"^\P{ASCII}$", "iv", input), None);
        assert_eq!(whole(r"^\P{ASCII}$", "iu", input), Some(0..1));
    }
    assert_eq!(whole(r"^\p{ASCII}+$", "iv", "ſK"), Some(0..2));
}

/// Lookbehind preserves the spelling of strings in a Unicode set.
/// Required empty matches leave the cursor and capture width unchanged.
#[test]
fn repeated_backward_strings() {
    assert_eq!(whole(r"(?<=^[\q{ab}])$", "v", "ab"), Some(2..2));
    assert_eq!(whole(r"(?<=^[\q{ab}])$", "v", "ba"), None);
    assert_eq!(
        exec(r"(?<=^.([\q{a|}]{2,4}))$", "v", "1", 0),
        Some(vec![Some(1..1), Some(1..1)])
    );
}

/// Refusing any charged step, including a charge after resumption, must
/// propagate the original failure. The exact work boundary permits success.
#[test]
fn every_step_can_be_refused() {
    let mut slots = Vec::new();
    let re = pattern(r"(?<a>a|b)+[\q{b|bc}]\k<a>$", "v", &mut slots);
    let input = units("abbcb");
    let (expected, total) = run(re, &input, 0, 256);
    assert!(expected.is_some());
    for allowance in 0..=total {
        let mut left = allowance;
        let mut step = || {
            left = left.checked_sub(1).ok_or(Cancelled)?;
            Ok(())
        };
        let mut matcher = Matcher::new(re, &input, 0);
        let mut stack = Vec::new();
        loop {
            match matcher.run(&mut stack, &mut step) {
                Ok(Outcome::NeedSpace(n)) => {
                    stack.resize(n.need(stack.len()).unwrap(), Frame::default())
                }
                Ok(Outcome::Matched(_)) => {
                    assert_eq!(allowance, total);
                    break;
                }
                Err(Error::Work(Cancelled)) => {
                    assert!(allowance < total);
                    break;
                }
                result => panic!("unexpected outcome {result:?}"),
            }
        }
        assert_eq!(left, 0);
    }
}

/// Reborrowing the terminal prefix preserves absent and empty captures.
/// A partial prefix must never masquerade as unmatched groups.
#[test]
fn reborrow_capture_prefix() {
    struct Unlimited;
    impl Work<()> for Unlimited {
        type Error = Infallible;
        fn step(&self, _: &mut ()) -> Result<bool, Infallible> {
            Ok(true)
        }
        async fn refill(&self, _: &mut ()) -> Result<(), Infallible> {
            unreachable!()
        }
    }

    let mut slots = Vec::new();
    let re = pattern("(a)?()(b)", "", &mut slots);
    let mut frames = vec![Frame::default(); 64];
    let input = units("!b");
    for len in [2, 3] {
        let mut matcher = Matcher::new(re, &input, 0);
        let mut budget = ();
        let future = advance_in(
            &mut matcher,
            (&mut frames, &mut budget),
            |(frames, budget)| Ok((frames.as_mut_slice(), *budget)),
            Unlimited,
            |(frames, budget)| Ok((&frames[..len], budget)),
        );
        let std::task::Poll::Ready(result) = std::pin::pin!(future)
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        else {
            panic!("unexpected refill")
        };
        if len == 2 {
            assert!(matches!(result, Err(Error::Capacity)));
            continue;
        }
        let Progress::Matched(matched, _) = result.unwrap() else {
            panic!("expected a match");
        };
        assert_eq!(matched.capture(0).unwrap(), Some(1..2));
        assert_eq!(matched.capture(1).unwrap(), None);
        assert_eq!(matched.capture(2).unwrap(), Some(1..1));
        assert_eq!(matched.capture(3).unwrap(), Some(1..2));
    }
}

/// Repeating a character needs bounded scratch even when the whole
/// subject matches. Every character still consumes at least one work unit.
#[test]
fn long_character_repeat() {
    let mut slots = Vec::new();
    let re = pattern(r"^\P{ASCII}+$", "u", &mut slots);
    let input = [0xd83d, 0xdc1b, 0xd800, 0x1234].repeat(65_536);
    let mut scratch = [Frame::default(); 4];
    let mut steps = 0;
    let mut matcher = Matcher::new(re, &input, 0);
    let outcome = matcher
        .run(&mut scratch, || {
            steps += 1;
            UNMETERED()
        })
        .unwrap();
    let Outcome::Matched(found) = outcome else {
        panic!("expected bounded match")
    };
    assert_eq!(found.capture(0).unwrap(), Some(0..input.len()));
    assert!((196_608..197_000).contains(&steps));
    let mut left = 100;
    let mut matcher = Matcher::new(re, &input, 0);
    let outcome = matcher.run(&mut scratch, || {
        if left == 0 {
            return Err(Cancelled);
        }
        left -= 1;
        Ok(())
    });
    assert!(matches!(outcome, Err(Error::Work(Cancelled))));
    assert!(matches!(
        matcher.run(&mut scratch, UNMETERED),
        Err(Error::InvalidState)
    ));
}

/// Shorter ends are tried one code point at a time in both directions.
/// Failed continuations restore captures without crossing the minimum.
#[test]
fn shorter_character_runs() {
    let input = "🐛ab🪺";
    assert_eq!(
        exec("^(.{2,4})(.)(.)$", "u", input, 0),
        Some(vec![Some(0..6), Some(0..3), Some(3..4), Some(4..6)])
    );
    assert_eq!(
        exec("(?<=^(.)(.)(.{2,4}))$", "v", input, 0),
        Some(vec![Some(6..6), Some(0..2), Some(2..3), Some(3..6)])
    );
    assert_eq!(whole("^.{3,4}..$", "u", input), None);
    assert_eq!(whole("^.{2,3}..$", "u", input), Some(0..6));
    assert_eq!(whole("^.{2,3}..$", "", input), None);
    assert_eq!(whole("^(?i:k+)k$", "u", "Kkk"), Some(0..3));
    assert_eq!(whole(r"^\P{Lowercase_Letter}+a$", "iu", "aa"), Some(0..2));
    assert_eq!(whole(r"^\P{Lowercase_Letter}+a$", "iv", "aa"), None);
    assert_eq!(whole(r"^[\q{ab|a}]+b$", "v", "abab"), Some(0..4));
}

/// Negated character runs reuse scratch when searching or shortening.
/// Bracket negation applies to the result of folding each property escape.
#[test]
fn negated_character_runs() {
    let mut slots = Vec::new();
    let re = pattern(r"[^:]*:", "u", &mut slots);
    let text = [0xd83d, 0xdc1b].repeat(128);
    let mut frames = [Frame::default(); 4];
    assert!(matches!(
        Matcher::new(re, &text, 0).run(&mut frames, UNMETERED),
        Ok(Outcome::NoMatch)
    ));
    assert_eq!(whole(r"^(?i:[^k]+)K$", "u", "🐛K"), Some(0..3));
    assert_eq!(whole(r"^(?i:[^k]+)K$", "u", "🐛kK"), None);
    assert_eq!(whole(r"^[^\P{ASCII}]+$", "iu", "ſK"), None);
    assert_eq!(whole(r"^[^\P{ASCII}]+$", "iv", "ſK"), Some(0..2));
    assert_eq!(
        exec(r"(?<=^(.)([^:]{1,3}))$", "v", "🐛a🪺", 0),
        Some(vec![Some(5..5), Some(0..2), Some(2..5)])
    );
}

/// Pausing before every unit, including inside variable-length scans, preserves
/// every capture and the exact amount of work across growth and backtracking.
#[test]
fn one_transition_at_a_time() {
    // Roll back the successful lookahead's capture, then retry the
    // shorter class string after the longer one exhausts the input.
    let retry = r"^(?:(?=(ab))x|([[\q{ab|a}]--[\q{ac}]]))b$";
    assert_eq!(
        exec(retry, "v", "ab", 0),
        Some(vec![Some(0..2), None, Some(0..1)])
    );
    for (source, flags, text) in [
        (retry, "v", "ab"),
        (r"^(a+)+$", "", "aaaaaab"),
        (r"^(?<x>a+)\k<x>$", "", "aaaa"),
        (r"(?<=\1(a{2}))b", "", "aaaab"),
        (r"([\q{🐛a|🐛}])\1", "v", "🐛a🐛a"),
        (r"^(?=ab)(?!ac)([\q{ab|a}])b$", "v", "ab"),
        (r"^(?:(?!a)b|(?=a)a)+?$", "", "aba"),
    ] {
        let mut slots = Vec::new();
        let re = pattern(source, flags, &mut slots);
        let input = units(text);
        let expected = run(re, &input, 0, 256);
        let mut matcher = Matcher::new(re, &input, 0);
        let mut frames = Vec::new();
        let mut charged = 0;
        let mut credit = false;
        let found = loop {
            let step = || {
                let paid = std::mem::take(&mut credit);
                charged += usize::from(paid);
                assert!(charged <= expected.1);
                Ok::<_, Infallible>(paid)
            };
            match matcher.advance(&mut frames, step).unwrap() {
                None => credit = true,
                Some(Outcome::NeedSpace(n)) => {
                    frames.resize(n.need(frames.len()).unwrap(), Frame::default())
                }
                Some(Outcome::Matched(m)) => {
                    break Some(
                        (0..=re.captures())
                            .map(|n| m.capture(n).unwrap())
                            .collect::<Vec<_>>(),
                    );
                }
                Some(Outcome::NoMatch) => break None,
            }
        };
        assert_eq!((found, charged), expected, "{source}");
    }
}

/// A cleared or misplaced row cannot report an unmatched group.
#[test]
fn resumed_groups_keep_their_ordinals() {
    let mut slots = Vec::new();
    let re = pattern("(a)(b|c)+", "", &mut slots);
    let text = units("ab");
    for clear in [false, true] {
        let mut matcher = Matcher::new(re, &text, 0);
        let mut stack = vec![Frame::default(); 4];
        let Outcome::NeedSpace(growth) = matcher.run(&mut stack, UNMETERED).unwrap() else {
            panic!("expected growth")
        };
        assert!(growth.need(stack.len()).unwrap() <= 32);
        stack[0] = if clear { Frame::default() } else { stack[1] };
        stack.resize(32, Frame::default());
        let Outcome::Matched(result) = matcher.run(&mut stack, UNMETERED).unwrap() else {
            panic!("expected whole match")
        };
        assert_eq!(result.whole(), 0..2);
        assert_eq!(result.capture(1), Err(InvalidCapture));
        assert_eq!(result.capture(2).unwrap(), Some(1..2));
    }
}
