#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_regexp::{
    Error, Flags, LegacyWork, Node, Set, Slot, Syntax, capacity, parse, parse_literal,
    verify_encoded,
};

const STEP: fn() -> Result<(), Infallible> = || Ok(());

fn syntax(literal: &str) -> Result<(), Error<Infallible>> {
    let mut slots = vec![Slot::default(); capacity(literal.len()).unwrap()];
    parse_literal(literal, &mut slots, STEP)?;
    Ok(())
}

/// Annex B extensions to pattern syntax remain available without a Unicode flag.
#[test]
fn annex_b_patterns() {
    for literal in [
        r"/\a/",
        r"/\é/",
        r"/\u/",
        r"/\8/",
        r"/[\d-z]/",
        "/(?=a)?/",
        "/a{z}/",
    ] {
        syntax(literal).unwrap();
    }
}

/// Capture numbering follows opening parentheses, and a repeat resets
/// exactly its own captures. References to a later capture are legal.
#[test]
fn captures_and_repeats() {
    let mut slots = [Slot::default(); 32];
    let p = parse_literal(r"/\3(a(b))+?(c)/u", &mut slots, STEP).unwrap();
    assert_eq!(p.captures(), 3);
    let Some(Node::Sequence(prefix, tail)) = p.node(p.root()) else {
        panic!()
    };
    assert!(matches!(p.node(tail), Some(Node::Capture(n, _)) if n.get() == 3));
    let Some(Node::Sequence(reference, repeated)) = p.node(prefix) else {
        panic!()
    };
    assert!(matches!(p.node(reference), Some(Node::Backref(n, _)) if n.get() == 3));
    let Some(Node::Repeat(repeat)) = p.node(repeated) else {
        panic!("missing repetition")
    };
    assert!(matches!(
        p.repeat(repeat),
        Some(jillclimb_regexp::Repeat {
            min: 1,
            max: None,
            lazy: true,
            first,
            end,
            ..
        }) if first.get() == 1 && end.get() == 3
    ));
}

/// Duplicate names must be separated by a disjunction, including across
/// nested groups. Escaped names and forward references share one ID.
#[test]
fn names_and_disjunctions() {
    let mut slots = [Slot::default(); 32];
    let p = parse_literal(r"/\k<𐀀>(?:(?<\uD800\uDC00>x)|(?<𐀀>y))/", &mut slots, STEP).unwrap();
    let name = p.name(1).unwrap();
    assert_eq!(p.name(2), Some(name));
    assert!(p.name(0).is_none() && p.name(3).is_none());
    let Some(Node::Sequence(reference, _)) = p.node(p.root()) else {
        panic!()
    };
    assert_eq!(
        p.node(reference),
        Some(Node::NamedBackref(name, Flags::default()))
    );
    let [cp] = p.letters(name).unwrap() else {
        panic!()
    };
    assert_eq!(cp.letter(), Some(0x1_0000));
    assert_eq!(syntax("/(?<q>)|((?<q>)|(?<q>))/"), Ok(()));
    for invalid in [
        r"/(?<x>)|((?<x>)|y)(?<\u0078>)/",
        "/(?<x>(?:(?<x>)|y))/",
        r"/(?<\u{d800}>)/",
        "/(?<1st>)/",
        "/(?<１２３>)/",
    ] {
        assert_eq!(
            syntax(invalid),
            Err(Error::Syntax(Syntax::Pattern)),
            "{invalid}"
        );
    }
}

/// Each pair of consecutive occurrences may be separated by a different
/// disjunction. Leaving that disjunction makes its captures reachable again.
#[test]
fn nested_duplicate_names() {
    for valid in [
        "/(?<x>a)|(?:(?<x>b)|(?<x>c))/",
        "/(?:(?<x>a)|(?<x>b))|(?<x>c)/",
        "/(?<x>a)|(?<x>b)|(?<x>c)/",
    ] {
        assert_eq!(syntax(valid), Ok(()), "{valid}");
    }
    for invalid in [
        "/(?:(?<x>a)|(?:(?<x>b)|(?<x>c)))(?<x>d)/",
        "/(?:(?<x>a)|(?<x>b))|(?<x>c)(?<x>d)/",
    ] {
        assert_eq!(
            syntax(invalid),
            Err(Error::Syntax(Syntax::Pattern)),
            "{invalid}"
        );
    }
}

/// Old writers checked every pair of duplicate names. Recover the
/// skipped checks across nested and interleaved groups in linear work.
#[test]
fn historical_capture_cost() {
    let n = 4096;
    let alternatives = vec!["(?<x>)"; n].join("|");
    for (pattern, expected) in [
        ("(?<x>a)|(?:(?<x>b)|(?<x>c))", 3),
        ("(?:(?<x>a)|(?<x>b))|(?<x>c)", 2),
        ("(?<x>a)|(((?<x>b)|(?<x>c))|(?<x>d))", 4 + 3 + 2),
        ("(?<x>)(?<y>)|(?<x>)(?<y>)|(?<x>)(?<y>)", 4),
        (&alternatives, (n - 1) * (n - 2)),
    ] {
        let bytes = pattern
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut slots = vec![Slot::default(); capacity(pattern.len()).unwrap()];
        let mut work = 0;
        jillclimb_regexp::parse_encoded(&bytes, &[], &mut slots, || {
            work += 1;
            STEP()
        })
        .unwrap();
        let mut legacy = Some(LegacyWork::new(usize::MAX));
        let mut polls = 0;
        let mut charged = 0;
        verify_encoded(&bytes, &[], &mut slots, &mut legacy, |amount| {
            polls += usize::from(amount == 0);
            charged += amount;
            STEP()
        })
        .unwrap();
        let costs = legacy.unwrap();
        assert_eq!(costs.current, work);
        assert_eq!(costs.early, Some(costs.late.unwrap() + expected));
        assert_eq!(work, charged);
        assert!(polls <= 4 * pattern.len());
        let early = costs.early.unwrap();
        for saved in [0, costs.late.unwrap(), early - 1, early] {
            let mut bounded = Some(LegacyWork::new(saved));
            verify_encoded(&bytes, &[], &mut slots, &mut bounded, |_| STEP()).unwrap();
            let bounded = bounded.unwrap();
            assert_eq!(bounded.early, (saved >= early).then_some(early));
            assert_eq!(bounded.late, costs.late);
            assert_eq!(bounded.current, work);
        }
        let cancel = verify_encoded(&bytes, &[], &mut slots, &mut legacy, |amount| {
            if amount == 0 { Err(5) } else { Ok(()) }
        });
        assert!(matches!(cancel, Err(Error::Work(5))));
    }
}

/// Reproduce the old newest-first name scan, including forward references,
/// unequal lengths, shared prefixes and repeated lookups after new names.
#[test]
fn historical_lookup_cost() {
    let mut legacy = Some(LegacyWork::new(usize::MAX));
    let mut charged = 0;
    let mut expected = 0;
    let mut slots = vec![Slot::default(); 1024];
    for (pattern, late) in [
        ("(?<x>)", 11),
        (r"\k<x>(?<y>)(?<x>)\k<y>", 41),
        (r"(?<aa>)(?<ab>)(?<a>)(?<b>)\k<aa>\k<a>\k<ab>", 93),
        (r"(?<\u{00078}>)\k<x>", 11 + 8 + 5 + 1 + 2 + 5),
    ] {
        let bytes = pattern
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        verify_encoded(&bytes, &[], &mut slots, &mut legacy, |amount| {
            charged += amount;
            STEP()
        })
        .unwrap();
        expected += late;
        let costs = legacy.unwrap();
        assert_eq!(costs.late, Some(expected), "{pattern}");
        assert_eq!(costs.early, Some(expected));
        assert_eq!(costs.current, charged);
    }
}

/// A thousand distinct names used to incur three comparisons per pair
/// plus one for each shared digit. Only charge the current linear parse.
#[test]
fn historical_lookup_bounds() {
    let pattern = (0..1000)
        .map(|i| format!("(?<x{i:03}>)"))
        .collect::<Vec<_>>()
        .join("");
    let bytes = pattern
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let mut slots = vec![Slot::default(); capacity(pattern.len()).unwrap()];
    let mut legacy = Some(LegacyWork::new(usize::MAX));
    let mut polls = 0;
    verify_encoded(&bytes, &[], &mut slots, &mut legacy, |_| {
        polls += 1;
        STEP()
    })
    .unwrap();
    let pairs = |n: usize| n * (n - 1) / 2;
    let search = 3 * pairs(1000) + 10 * pairs(100) + 100 * pairs(10);
    assert_eq!(legacy.unwrap().late, Some(search + 16_001));
    assert!(polls < 10 * pattern.len());

    // Overflow rules out old costs only, not a valid current image.
    let mut prior = LegacyWork::new(usize::MAX);
    prior.late = Some(usize::MAX);
    prior.early = Some(usize::MAX);
    let mut legacy = Some(prior);
    verify_encoded(&bytes, &[], &mut slots, &mut legacy, |_| STEP()).unwrap();
    let costs = legacy.unwrap();
    assert_eq!(costs.early, None);
    assert_eq!(costs.late, None);
    assert!(costs.current > 0);
}

/// Class operators follow the v grammar and propagate `MayContainStrings`,
/// including a zero-length alternative and an intersection with a singleton.
#[test]
fn string_classes() {
    let mut slots = [Slot::default(); 64];
    let p = parse_literal(r"/[[\q{ab|}]--\p{ASCII}]/v", &mut slots, STEP).unwrap();
    let Some(Node::Class(set, _)) = p.node(p.root()) else {
        panic!()
    };
    assert!(matches!(p.set(set), Some(Set::Difference(..))));
    assert!(p.may_contain_strings(set));
    assert_eq!(p.max_units(set), Some(4));
    for valid in [
        r"/[^\q{ab|}&&[a]]/v",
        r"/[^a--\q{ab}]/v",
        r"/[^\q{a|\u{1F916}}]/v",
        r"/[[a-z]&&\p{sc=Latn}&&\P{Lu}]/vi",
        r"/[\&\&\[\]\{\}\-\|\(\)\/]/v",
        r"/\p{RGI_Emoji}/v",
    ] {
        assert_eq!(syntax(valid), Ok(()), "{valid}");
    }
    for invalid in [
        r"/[a-b&&c]/v",
        r"/[a--b&&c]/v",
        r"/[a&&bc]/v",
        r"/[a--b-c]/v",
        r"/[a&&&b]/v",
        r"/[a--]/v",
        r"/[-]/v",
        r"/[!!]/v",
        r"/[\q{a|!!}]/v",
        r"/[\q{\d}]/v",
        r"/[^\q{ab}--\q{ab}]/v",
        r"/[^\q{}]/v",
        r"/\P{RGI_Emoji}/v",
        r"/\p{Basic_Emoji}/u",
        r"/\p{script=Latin}/u",
        r"/\p{sc=Lu}/u",
        r"/\p{L=/u",
    ] {
        assert_eq!(
            syntax(invalid),
            Err(Error::Syntax(Syntax::Pattern)),
            "{invalid}"
        );
    }
}

/// Annex B extends only legacy patterns. Modifier groups are lexical
/// and assertions cannot be quantified except for legacy lookaheads.
#[test]
fn grammar_modes() {
    for pattern in [r"[\d-a]", r"\u{110000}", r"\c1", r"\a", r"(?=a)?"] {
        assert_eq!(syntax(&format!("/{pattern}/")), Ok(()), "{pattern}");
        assert_eq!(
            syntax(&format!("/{pattern}/u")),
            Err(Error::Syntax(Syntax::Pattern)),
            "{pattern}"
        );
    }
    for (pattern, cause) in [("a{", Syntax::Quantifier), ("}", Syntax::AtomCharacter)] {
        assert_eq!(syntax(&format!("/{pattern}/")), Ok(()), "{pattern}");
        assert_eq!(syntax(&format!("/{pattern}/u")), Err(Error::Syntax(cause)));
    }
    assert_eq!(syntax("/a{5,1}/"), Err(Error::Syntax(Syntax::Quantifier)));
    assert_eq!(syntax("/x**/"), Err(Error::Syntax(Syntax::AtomCharacter)));
    for (bad, cause) in [
        ("/(/", Syntax::UnclosedGroup),
        ("/)/", Syntax::UnmatchedParenthesis),
        ("/[/", Syntax::UnclosedClass),
        ("/[z-a]/", Syntax::ReversedRange),
        ("/a/guv", Syntax::Flags),
        ("/a/gg", Syntax::Flags),
    ] {
        assert_eq!(syntax(bad), Err(Error::Syntax(cause)), "{bad}");
    }
    for bad in ["/{3}/", "/^+/", "/(?<=a)?/", "/x/x/", "/a\\\nb/"] {
        assert_eq!(syntax(bad), Err(Error::Syntax(Syntax::Pattern)), "{bad}");
    }
    let mut slots = [Slot::default(); 10];
    let p = parse_literal("/(?s-i:.)a/i", &mut slots, STEP).unwrap();
    let Some(Node::Sequence(dot, a)) = p.node(p.root()) else {
        panic!()
    };
    let Some(Node::Dot(scoped)) = p.node(dot) else {
        panic!()
    };
    assert!(scoped.dot_all() && !scoped.ignore_case());
    assert_eq!(p.node(a), Some(Node::Literal(97, p.flags())));
    assert!(!p.flags().dot_all() && p.flags().ignore_case());
}

/// Only a reference to a nonexistent capture gets the specific error.
/// Legacy escapes, forward references and invalid class escapes stay distinct.
#[test]
fn unknown_captures() {
    for body in [r"\8", r"\1", r"\k<x>", r"(?i:a)(b)\2", r"()\4294967296"] {
        assert_eq!(syntax(&format!("/{body}/")), Ok(()), "{body}");
        for flag in ['u', 'v'] {
            assert_eq!(
                syntax(&format!("/{body}/{flag}")),
                Err(Error::Syntax(Syntax::Backreference)),
                "{body}"
            );
        }
    }
    for flag in ["", "u", "v"] {
        assert_eq!(syntax(&format!(r"/\1\k<x>(?<x>a)/{flag}")), Ok(()));
        assert_eq!(
            syntax(&format!(r"/\k<missing>(?<other>)/{flag}")),
            Err(Error::Syntax(Syntax::Backreference))
        );
    }
    for bad in [r"/[\1]/u", r"/[\8]/v", r"/\k<1bad>/u", r"/\01/u"] {
        assert_eq!(syntax(bad), Err(Error::Syntax(Syntax::Pattern)), "{bad}");
    }
}

/// A compiled constructor pattern survives the loss of its UTF-16 source,
/// including unpaired surrogates and the empty pattern.
#[test]
fn constructor() {
    let mut slots = [Slot::default(); 4];
    let p = {
        let source = vec![0xd800];
        parse(&source, Flags::default(), &mut slots, STEP).unwrap()
    };
    assert_eq!(p.node(p.root()), Some(Node::Literal(0xd800, p.flags())));
    let p = parse(&[], Flags::default(), &mut slots, STEP).unwrap();
    assert_eq!(p.node(p.root()), Some(Node::Empty));
}

/// Every cancellation point stays distinguishable from syntax. Scratch may
/// be reused after work failure or capacity refusal.
#[test]
fn cancellation_and_reuse() {
    let literal = r"/(?<x>[\q{ab|c}])|(?<\u0078>x){1,3}/v";
    let mut slots = vec![Slot::default(); capacity(literal.len()).unwrap()];
    let mut count = 0;
    parse_literal(literal, &mut slots, || {
        count += 1;
        STEP()
    })
    .unwrap();
    for stop in 0..count {
        let mut n = 0;
        let result = parse_literal(literal, &mut slots, || {
            if n == stop {
                return Err(stop);
            }
            n += 1;
            Ok(())
        });
        assert_eq!(result.unwrap_err(), Error::Work(stop));
    }
    for limit in 0..slots.len() {
        match parse_literal(literal, &mut slots[..limit], STEP) {
            Err(Error::Capacity) => {}
            Ok(p) => assert_eq!(p.captures(), 2),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(capacity(usize::MAX), None);
    let p = parse_literal("/(a)(b)/", &mut slots, STEP).unwrap();
    assert!(p.name(1).is_none() && p.name(2).is_none());
}

/// Guest nesting uses bounded arena storage even on a small native stack.
#[test]
fn deep_nesting() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut input = String::from("/");
            for c in "([])".chars() {
                input.extend(std::iter::repeat_n(c, 10_000));
            }
            input.push_str("/v");
            syntax(&input).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Mode-specific restrictions apply only in their grammar context. These
/// cases reduce disagreements found by bounded seeded constructor probes.
#[test]
fn context_sensitive_punctuation() {
    let mut slots = [Slot::default(); 32];
    let flags = Flags::parse(&[u16::from(b'v')]).unwrap();
    let raw = "/!!--".encode_utf16().collect::<Vec<_>>();
    parse(&raw, flags, &mut slots, STEP).unwrap();
    // The triple of atoms \D, dash, dash forms an Annex B union.
    assert_eq!(syntax(r"/[\D--+]/"), Ok(()));
    assert_eq!(syntax(r"/[\k]/"), Ok(()));
    for invalid in [
        r"/(?<x>)[\k]/",
        r"/[\🐛]/u",
        r"/[\ä]/v",
        r"/[\q{\D}]/v",
        r"/[;\b&&$]/v",
    ] {
        assert_eq!(
            syntax(invalid),
            Err(Error::Syntax(Syntax::Pattern)),
            "{invalid}"
        );
    }
}

/// Packed, unaligned pool operands preserve surrogate units and Unicode
/// pairs. Invalid flags, truncated units and malformed syntax fail early.
#[test]
fn bytecode_operands() {
    let mut slots = [Slot::default(); 12];
    assert!(matches!(
        jillclimb_regexp::parse_encoded(&[b'\\', 0, b'1', 0], &[b'u', 0], &mut slots, STEP),
        Err(Error::Syntax(Syntax::Backreference))
    ));
    let bytes = [0, 0, 216, 0, 220];
    let p = jillclimb_regexp::parse_encoded(&bytes[1..], &[b'u', 0], &mut slots, STEP).unwrap();
    assert_eq!(p.node(p.root()), Some(Node::Literal(0x10000, p.flags())));
    let p = jillclimb_regexp::parse_encoded(&bytes[1..3], &[b'v', 0], &mut slots, STEP).unwrap();
    assert_eq!(p.node(p.root()), Some(Node::Literal(0xd800, p.flags())));
    assert!(matches!(
        jillclimb_regexp::parse_encoded(&[b'[', 0], &[], &mut slots, STEP),
        Err(Error::Syntax(Syntax::UnclosedClass))
    ));
    for (source, flags) in [
        (&bytes[..], &[][..]),
        (&bytes[1..], b"u".as_slice()),
        (&bytes[1..], &[b'g', 1]),
        (&bytes[1..], &[b'u', 0, b'v', 0]),
        (&bytes[1..], &[b'y', 0, b'y', 0]),
    ] {
        assert!(matches!(
            jillclimb_regexp::parse_encoded(source, flags, &mut slots, STEP),
            Err(Error::Syntax(Syntax::Pattern))
        ));
    }
    assert!(matches!(
        jillclimb_regexp::parse_encoded(&bytes[1..], &[], &mut slots, || Err(7)),
        Err(Error::Work(7))
    ));
}

/// The packed literal reader uses lexical delimiter constraints. Runtime
/// constructor patterns may instead be empty or contain raw slash or LF.
#[test]
fn packed_literal_delimiters() {
    let mut slots = [Slot::default(); 16];
    for input in [
        "",
        "/",
        "a/b",
        "\n",
        "\\\n",
        "\r",
        "\\\r",
        "\u{2028}",
        "\\\u{2029}",
    ] {
        let units = input.encode_utf16().collect::<Vec<_>>();
        let bytes = units
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect::<Vec<_>>();
        assert!(matches!(
            jillclimb_regexp::parse_encoded(&bytes, &[], &mut slots, STEP),
            Err(Error::Syntax(Syntax::Pattern))
        ));
        parse(&units, Flags::default(), &mut slots, STEP).unwrap();
    }
    for input in [r"\/", "[/]", r"\n", r"\u2028"] {
        let bytes = input
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        jillclimb_regexp::parse_encoded(&bytes, &[b'u', 0], &mut slots, STEP).unwrap();
    }
}

/// An arena reference grants access only to its actual entry kind. Class
/// strings and group names expose their own decoded letters, never nodes.
#[test]
fn arena_entry_kinds() {
    let mut slots = [Slot::default(); 32];
    assert_eq!(Slot::default().letter(), None);
    let p = parse_literal(r"/(?<\u006E>[\q{\u{1F320}y}])/v", &mut slots, STEP).unwrap();
    let Some(Node::Capture(jillclimb_regexp::CaptureNumber::FIRST, body)) = p.node(p.root()) else {
        panic!("missing capture");
    };
    let Some(Node::Class(set, _)) = p.node(body) else {
        panic!("missing character class");
    };
    let Some(Set::String(text)) = p.set(set) else {
        panic!("missing class string");
    };
    let name = p.name(1).unwrap();
    for (letters, expected) in [
        (p.letters(name).unwrap(), "n"),
        (p.string(text).unwrap(), "🌠y"),
    ] {
        assert_eq!(letters.len(), expected.chars().count());
        for (slot, ch) in letters.iter().zip(expected.chars()) {
            assert_eq!(slot.letter(), Some(u32::from(ch)));
        }
    }
    assert!(p.may_contain_strings(set));

    // IDs encode the entry kind, but an unrelated arena still needs checks.
    let mut other = [Slot::default(); 32];
    let q = parse_literal("/a/", &mut other, STEP).unwrap();
    assert!(p.node(q.root()).is_none());
    assert!(q.set(set).is_none());
    assert!(q.letters(name).is_none());
    assert!(q.string(text).is_none());
}

/// Decoded name continuations and the delimiters of Unicode property escapes
/// and class strings are validated in their grammar context.
#[test]
fn rejects_malformed_name_and_set_operands() {
    for (bad, good) in [
        (r"/(?<a\u002D>b)/u", r"/(?<a\u200C>b)/u"),
        (r"/\pL/u", r"/\p{L}/u"),
        (r"/[\qz]/v", r"/[\q{z}]/v"),
        (r"/[[a]-b]/v", r"/[[a]--b]/v"),
        (r"/[\q{\p{L}}]/v", r"/[\q{\u0061}]/v"),
    ] {
        assert_eq!(syntax(bad), Err(Error::Syntax(Syntax::Pattern)), "{bad}");
        assert_eq!(syntax(good), Ok(()), "{good}");
    }
}

/// Each decoded name character, including in a forward reference, permits
/// the runtime to suspend, even inside a braced Unicode escape.
#[test]
fn resumable_names() {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    struct Bounded(usize);

    impl jillclimb_regexp::Tick for Bounded {
        type Error = Infallible;

        fn tick(&mut self) -> Result<(), Infallible> {
            self.0 += 1;
            assert!(self.0 < 64, "unbounded name scan");
            Ok(())
        }
    }

    impl jillclimb_regexp::Work for Bounded {
        async fn step(&mut self) -> Result<(), Infallible> {
            self.0 = 0;
            Ok(())
        }
    }

    let prefix = "a".repeat(1024);
    let zeros = "0".repeat(1024);
    let input = format!(r"\k<{prefix}>(?<{prefix}b>)(?<{prefix}>)(?<{prefix}\u{{{zeros}63}}>)");
    let units: Vec<_> = input.encode_utf16().collect();
    let mut slots = vec![Slot::default(); capacity(units.len()).unwrap()];
    let mut parse = pin!(jillclimb_regexp::parse_runtime(
        &units,
        Flags::default(),
        &mut slots,
        Bounded(0)
    ));
    let Poll::Ready(Ok(pattern)) = parse.as_mut().poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("missing capture");
    };
    let name = pattern.name(2).unwrap();
    assert_eq!(pattern.letters(name).unwrap().len(), prefix.len());
    assert_ne!(name, pattern.name(1).unwrap());
    assert_ne!(name, pattern.name(3).unwrap());
    syntax(r"/(?<abc>x)|(?<ab\u0063>y)/").unwrap();
    assert_eq!(
        syntax(r"/(?<abc>x)(?<ab\u0063>y)/"),
        Err(Error::Syntax(Syntax::Pattern))
    );
}

/// A handle from a different pattern might address a non-repetition slot.
#[test]
fn reject_foreign_repeat_kind() {
    let mut slots = [Slot::default(); 8];
    let p = parse_literal("/a*/", &mut slots, STEP).unwrap();
    let Some(Node::Repeat(repeat)) = p.node(p.root()) else {
        panic!("missing repetition")
    };
    let other = parse_literal("/ab/", &mut slots, STEP).unwrap();
    assert!(other.repeat(repeat).is_none());
}
