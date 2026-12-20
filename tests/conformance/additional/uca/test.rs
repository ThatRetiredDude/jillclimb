//! [UTS #10 rev. 53 §12.2](https://www.unicode.org/reports/tr10/tr10-53.html#Conformance_Tests)
//! at identical strength, Unicode 17 DUCET.
//! This verifies the public collation algorithm. ECMA-402 exposes different
//! strengths and permits locale tailoring, including the separate CLDR order.
//! The annotated files repeat the SHORT inventories with informational keys.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::OnceCell;
use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use std::time::Duration;

use base16ct::lower::encode_string as lower_hex;
use jillclimb::{Budget, Ducet, Fault};
use jillclimb_host::{Deadline, conformance_policy};
use jillclimb_observations::Outcome;
use jillclimb_subject::{Error, supervise};
use sha2::{Digest, Sha256};

const ROWS: [usize; 2] = [208_070, 229_860];
// S3.10 makes ties possible only for equal NFD sequences. Independently
// expand each point using NormalizationTest.txt Part 1 (c1 -> c3, identity
// for absent points) and stably order each nonstarter run by combining class
// from UnicodeData.txt, both Unicode 17. There are 4,346 and 4,396 canonical ties.
// Hash "Equal\n" for those pairs and "Less\n" otherwise, in inventory order.
const SIGNS: &str = "80788dc3d3c3051a3c36530e705196cf35277a6ab8c794413d406c81009eceda";

struct Profile {
    name: &'static str,
    mode: Ducet,
    first: usize,
    rows: Vec<Box<[u16]>>,
    issue: OnceCell<Option<String>>,
}

impl Profile {
    fn read(root: &Path, mode: Ducet) -> jillclimb_observations::Result<Self> {
        let name = match mode {
            Ducet::NonIgnorable => "CollationTest_NON_IGNORABLE_SHORT.txt",
            Ducet::Shifted => "CollationTest_SHIFTED_SHORT.txt",
        };
        let text = fs::read_to_string(root.join(name))?;
        let (header, body) = text.split_once("\n\n").ok_or("missing UCA header")?;
        if !header.starts_with(&format!("# {name}\n"))
            || !header.lines().all(|line| line.starts_with('#'))
            || !header.contains("\n# UCA Version: 17.0.0\n# UCD Version: 17.0.0\n")
        {
            return Err(format!("invalid header in {name}").into());
        }
        let first = header.lines().count() + 2;
        let expected = match mode {
            Ducet::NonIgnorable => ROWS[0],
            Ducet::Shifted => ROWS[1],
        };
        let mut rows = Vec::with_capacity(expected);
        for (i, line) in body.lines().enumerate() {
            rows.push(decode(line).ok_or_else(|| format!("invalid {name}:{}", first + i))?);
        }
        if rows.len() != expected {
            return Err(format!("expected {expected} rows in {name}, found {}", rows.len()).into());
        }
        Ok(Self {
            name,
            mode,
            first,
            rows,
            issue: OnceCell::new(),
        })
    }

    fn observe(&self, left: &[u16], right: &[u16]) -> Outcome {
        let issue = self.issue.get_or_init(|| probe(self.mode, compare));
        match compare(self.mode, left, right) {
            Ok(order) => verdict(order, issue.as_deref()),
            Err(error) => error.into(),
        }
    }
}

type Comparison = Result<Ordering, Error>;

fn compare(mode: Ducet, left: &[u16], right: &[u16]) -> Comparison {
    compare_before(Deadline::default(), mode, left, right)
}

fn compare_before(deadline: Deadline, mode: Ducet, left: &[u16], right: &[u16]) -> Comparison {
    supervise(deadline, |host| {
        let mut budget = Budget::new(&conformance_policy());
        let len = Ducet::capacity(host, &mut budget, left, right)?;
        let mut scratch = Vec::new();
        scratch.try_reserve_exact(len).map_err(Fault::Host)?;
        scratch.resize(len, 0);
        Ok(mode.compare(host, &mut budget, left, right, &mut scratch)?)
    })
}

// The files include lone surrogates. Reject only explicit adjacent high/low
// code points that UTF-16 would reinterpret as a single supplementary point.
fn decode(line: &str) -> Option<Box<[u16]>> {
    let mut units = Vec::new();
    for field in line.split_ascii_whitespace() {
        if !(4..=6).contains(&field.len()) || !field.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let point = u32::from_str_radix(field, 16).ok()?;
        if let Ok(unit) = u16::try_from(point) {
            if matches!(unit, 0xdc00..=0xdfff) && matches!(units.last(), Some(0xd800..=0xdbff)) {
                return None;
            }
            units.push(unit);
        } else {
            units.extend_from_slice(char::from_u32(point)?.encode_utf16(&mut [0; 2]));
        }
    }
    (!units.is_empty()).then(|| units.into_boxed_slice())
}

// The upstream <= assertion alone cannot detect a comparator that returns
// zero or drops levels. Require distinguishing observations in both directions.
fn probe(mode: Ducet, compare: fn(Ducet, &[u16], &[u16]) -> Comparison) -> Option<String> {
    let plus = match mode {
        Ducet::NonIgnorable => Ordering::Less,
        Ducet::Shifted => Ordering::Greater,
    };
    let probes: &[(&[u16], &[u16], Ordering)] = &[
        // DUCET makes '+' variable, while CLDR does not.
        (&[0x2b, 0x62], &[0x61], plus),
        // Tertiary case and a canonical tie.
        (&[0x61], &[0x41], Ordering::Less),
        (&[0x65, 0x301], &[0xe9], Ordering::Equal),
        (&[0xd800], &[0xd801], Ordering::Less),
        // '?' sorts before '"' even when both shift to level four.
        (&[0x3f], &[0x22], Ordering::Less),
        // Identical level uses code points and a unique minimum for U+FFFE.
        (&[0xfe00], &[0xdb40, 0xdc01], Ordering::Less),
        (&[0xfffe, 0], &[0, 0xfffe], Ordering::Less),
    ];
    for &(a, b, expected) in probes {
        for (left, right, want) in [(a, b, expected), (b, a, expected.reverse())] {
            let actual = compare(mode, left, right);
            if !matches!(actual, Ok(order) if order == want) {
                return Some(format!(
                    "{left:X?} vs {right:X?}, expected {want:?}, got {actual:?}"
                ));
            }
        }
    }
    None
}

fn verdict(order: Ordering, issue: Option<&str>) -> Outcome {
    if order == Ordering::Greater {
        Outcome::Mismatch(format!("{order:?}"))
    } else if let Some(reason) = issue {
        Outcome::Ambiguous(format!("{order:?}, control failed for {reason}"))
    } else {
        Outcome::Pass(format!("{order:?}"))
    }
}

/// Both complete SHORT lists must be nondecreasing, including every surrogate row.
/// Each ID identifies the physical line of the second string of a real pair.
#[test]
fn profile() -> jillclimb_observations::Result<()> {
    let root =
        jillclimb_observations::upstream()?.join("unicodetools/data/uca/17.0.0/CollationTest");
    let profiles = [
        Profile::read(&root, Ducet::NonIgnorable)?,
        Profile::read(&root, Ducet::Shifted)?,
    ];
    let mut cases = Vec::with_capacity(ROWS[0] + ROWS[1] - 2);
    for profile in &profiles {
        for (i, pair) in profile.rows.array_windows::<2>().enumerate() {
            let id = format!("{}:{}", profile.name, profile.first + i + 1);
            cases.push((id, (profile, pair)));
        }
    }
    let count = cases.len();
    let mut passed = 0;
    let mut signs = Sha256::new();
    let result = jillclimb_observations::run(cases, |(profile, [a, b])| {
        let outcome = profile.observe(a, b);
        if let Outcome::Pass(order) = &outcome {
            signs.update(order);
            signs.update(b"\n");
            passed += 1;
        }
        outcome
    });
    // Check after the single-shard report is complete to retain raw outcomes
    // even if an apparently sorted result hides incorrect ties.
    if passed == count && lower_hex(&signs.finalize()) != SIGNS {
        return Err("DUCET identical-strength ties differ from Unicode 17 NFD".into());
    }
    result
}

/// Preserve supplementary points and lone surrogates without accepting
/// malformed hexadecimal values or silently coalescing explicit surrogates.
#[test]
fn encoding() {
    assert_eq!(
        decode("D800 10000 DC00").unwrap().as_ref(),
        &[0xd800, 0xd800, 0xdc00, 0xdc00]
    );
    for invalid in ["", "D800 DC00", "110000", "+123", "XYZ0", "0061;"] {
        assert!(decode(invalid).is_none());
    }
}

/// Constant and binary comparators cannot earn upstream credit, including
/// apparent ordered pairs. An inversion must fail even without a control error.
#[test]
fn negative_controls() {
    for mode in [Ducet::NonIgnorable, Ducet::Shifted] {
        let issue = probe(mode, |_, _, _| Ok(Ordering::Equal)).unwrap();
        assert!(matches!(
            verdict(Ordering::Equal, Some(&issue)),
            Outcome::Ambiguous(_)
        ));
        assert!(probe(mode, |_, _, _| Ok(Ordering::Less)).is_some());
        assert!(probe(mode, |_, a, b| Ok(a.cmp(b))).is_some());
        assert!(matches!(
            verdict(Ordering::Greater, None),
            Outcome::Mismatch(_)
        ));
    }
}

/// A deadline also bounds direct-library comparisons and cannot turn
/// cancellation into a successful ordering. The next pair is independent.
#[test]
fn timed_out_comparison() {
    let mode = Ducet::NonIgnorable;
    let error = compare_before(Deadline::new(Duration::ZERO), mode, &[97], &[98]).unwrap_err();
    assert!(matches!(Outcome::from(error), Outcome::Timeout(_)));
    assert_eq!(compare(mode, &[97], &[98]).unwrap(), Ordering::Less);
}
