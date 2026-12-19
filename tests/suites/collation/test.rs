//! CLDR root order and ECMA-402 `CompareStrings` properties.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::env;
use std::fs;

use jillclimb_collation::{capacity, compare};
use jillclimb_collator_style::{
    CaseFirst, Collation, Locale, Options, Order, Sensitivity, Settings, Usage,
};
use jillclimb_policy::Fault;
use jillclimb_utf16::{CodePoint, Writer};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn order(settings: Settings, a: &[u16], b: &[u16]) -> Ordering {
    let size = capacity::<()>(a, b, || Ok(())).unwrap();
    compare::<()>(settings, a, b, &mut vec![0; size], || Ok(())).unwrap()
}

fn check(settings: Settings, a: &str, b: &str, expected: Ordering) {
    assert_eq!(
        order(settings, &units(a), &units(b)),
        expected,
        "{settings:?} {a:?} {b:?}"
    );
    assert_eq!(order(settings, &units(b), &units(a)), expected.reverse());
}

/// German search imports both root search and phonebook expansions.
/// Canonical equivalents and skipped lower-class accents survive expansion.
#[test]
fn german() {
    let standard = Order::sort(Locale::German);
    let search = Order::search(Locale::German);
    let phonebook = Order::new(Locale::German, Usage::SortBy(Collation::Phonebook)).unwrap();
    for order in [standard, search, phonebook] {
        let settings = Settings {
            order,
            ..Settings::default()
        };
        for (umlaut, expanded) in [("Ä", "AE"), ("ö", "oe"), ("Ü", "UE")] {
            check(
                settings,
                umlaut,
                expanded,
                if order == standard {
                    Ordering::Less
                } else {
                    Ordering::Greater
                },
            );
        }
        check(settings, "ä\u{323}", "a\u{323}\u{308}", Ordering::Equal);
        let base = Settings {
            sensitivity: Sensitivity::Base,
            ..settings
        };
        check(
            base,
            "Müller",
            "Mueller",
            if order == standard {
                Ordering::Greater
            } else {
                Ordering::Equal
            },
        );
        check(
            base,
            "≠",
            "=",
            if order == search {
                Ordering::Greater
            } else {
                Ordering::Equal
            },
        );
    }
}

/// Thai reordering preserves the digit group and preposed-vowel contractions.
/// Shifted handling affects both newly variable signs, but retains letters.
#[test]
fn thai() {
    let settings = Settings {
        order: Order::sort(Locale::Thai),
        ..Settings::default()
    };
    for (a, b) in [
        ("\u{1d371}", "ก"),
        ("ก", "a"),
        ("ฺ", "a"),
        ("ๅ", "a"),
        ("a", "ໞ"),
        ("a", "ເໞ"),
        ("เก", "ข"),
        ("ฯ", "๚"),
        ("๛", "ๆ"),
        ("๎", "์"),
        ("์", "็"),
        ("ํ", "ะ"),
        ("า", "ๅ"),
        ("าํ", "ํา"),
        ("ํา", "ำ"),
        ("ๅํ", "ํๅ"),
        ("ไ", "ฺ"),
    ] {
        check(settings, a, b, Ordering::Less);
    }
    let shifted = Settings {
        ignore_punctuation: true,
        ..settings
    };
    check(shifted, "กฯๆ", "ก", Ordering::Equal);
    check(shifted, "กฺ", "ก", Ordering::Greater);
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    check(base, "า", "ๅ", Ordering::Equal);
    check(base, "ำ", "าํ", Ordering::Equal);
}

/// Locale rules apply to both default sorting and search. Importing
/// search preserves disjoint root rules such as Korean Jamo equivalence.
#[test]
fn latin_letters() {
    for (locale, pairs) in [
        (Locale::Spanish, [("n", "ñ"), ("Ñ", "o"), ("ch", "cz")]),
        (Locale::Swedish, [("z", "å"), ("å", "ä"), ("ä", "ö")]),
        (Locale::Turkish, [("ç", "d"), ("ı", "i"), ("ş", "t")]),
    ] {
        for order in [Order::sort(locale), Order::search(locale)] {
            let settings = Settings {
                order,
                sensitivity: Sensitivity::Base,
                ..Settings::default()
            };
            for (left, right) in pairs {
                check(settings, left, right, Ordering::Less);
            }
            if order.usage() == Usage::Search {
                check(settings, "각", "가ᄀ", Ordering::Equal);
                check(settings, "l", "l·", Ordering::Equal);
            }
        }
    }
    let turkish = Settings {
        order: Order::sort(Locale::Turkish),
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    check(turkish, "I", "ı", Ordering::Equal);
    check(turkish, "İ", "i", Ordering::Equal);
    check(turkish, "I\u{323}\u{307}", "İ", Ordering::Equal);
    check(turkish, "I\u{300}\u{307}", "İ", Ordering::Less);
}

/// Traditional Spanish contracts CH and LL. Swedish extends thorn
/// with H and gives V and W the same primary only in traditional order.
#[test]
fn traditional() {
    let trad = Usage::Locale(Collation::Traditional);
    let mut settings = Settings {
        order: Order::new(Locale::Spanish, trad).unwrap(),
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    check(settings, "ch", "cz", Ordering::Greater);
    check(settings, "Ch", "CH", Ordering::Equal);
    check(settings, "ll", "lz", Ordering::Greater);
    check(settings, "cH", "cz", Ordering::Less);
    for end in ["ll", "Ll", "LL", "llll", "llLl"] {
        for ignore_punctuation in [true, false] {
            let dotted = format!("{end}·");
            let base = Settings {
                ignore_punctuation,
                ..settings
            };
            check(base, end, &dotted, Ordering::Equal);
            let accent = Settings {
                sensitivity: Sensitivity::Accent,
                ..base
            };
            check(accent, end, &dotted, Ordering::Less);
        }
    }
    settings.order = Order::new(Locale::Swedish, trad).unwrap();
    check(settings, "W", "v", Ordering::Equal);
    check(settings, "þ", "th", Ordering::Equal);
    check(settings, "Þ", "TH", Ordering::Equal);
    settings.order = Order::sort(Locale::Swedish);
    check(settings, "W", "v", Ordering::Greater);
    assert!(Order::new(Locale::German, trad).is_none());
}

/// Every adjacent JIS pair respects the order in the pinned tailoring.
/// Untailored Han follows JIS and moves with it before other scripts.
#[test]
fn japanese_primaries() {
    let settings = Settings {
        order: Order::sort(Locale::Japanese),
        ..Settings::default()
    };
    let xml = fs::read_to_string(env::var_os("JAPANESE").unwrap()).unwrap();
    let (_, rows) = xml.split_once("&[last regular]<*").unwrap();
    let points = units(rows.lines().next().unwrap());
    assert_eq!(points.len(), 6355);
    for pair in points.windows(2) {
        assert_eq!(order(settings, &pair[..1], &pair[1..]), Ordering::Less);
    }
    for (a, b) in [
        ("㍾", "㍽"),
        ("㍼", "㍻"),
        ("㍻", "㋿"),
        ("㋿", "令和"),
        ("z", "ぁ"),
        ("ん", "亜"),
        ("亜", "一"),
        ("一", "丂"),
        ("丂", "𠀀"),
        ("𠀀", "α"),
        ("⼀", "α"),
        ("あ", "ㄅ"),
    ] {
        check(settings, a, b, Ordering::Less);
    }
    let search = Settings {
        order: Order::search(Locale::Japanese),
        ..settings
    };
    check(search, "亜", "一", Ordering::Greater);
    check(search, "あ", "α", Ordering::Greater);
}

/// Kana length and iteration marks depend on the contiguous preceding
/// letters. An incomplete prefix or intervening mark keeps its own mapping.
#[test]
fn japanese_contexts() {
    let settings = Settings {
        order: Order::sort(Locale::Japanese),
        ..Settings::default()
    };
    for (a, b) in [
        ("ＡＢ１２", "AB12"),
        ("＇＃＼", "'#\\"),
        ("　￣", "  "),
        ("あア", "ｱｱ"),
        ("がゝ", "カ\u{3099}ヽ"),
        ("ギヾ", "き\u{3099}ゝ\u{3099}"),
        ("が", "カ\u{3099}"),
        ("ぱー", "パー"),
    ] {
        check(settings, a, b, Ordering::Equal);
    }
    for (a, b) in [
        ("あー", "あぁ"),
        ("あぁ", "あゝ"),
        ("あゝ", "ああ"),
        ("がか", "がゝ"),
        ("がゝ", "がが"),
        ("より", "ゟ"),
        ("コト", "ヿ"),
    ] {
        check(settings, a, b, Ordering::Less);
    }
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    check(base, "がー", "かあ", Ordering::Equal);
    check(base, "か\u{334}\u{3099}ー", "がー", Ordering::Less);
    check(base, "きゝ\u{334}\u{3099}", "きぎ", Ordering::Equal);
}

/// Every adjacent pair must have the same order, including ties, as the keys in
/// both CLDR 48.2 inventories. ECMA-402 stops before the fourth level.
#[test]
fn cldr_order() {
    for (name, ignore_punctuation) in [("NON_IGNORABLE", false), ("SHIFTED", true)] {
        let data = fs::read_to_string(env::var_os(name).unwrap()).unwrap();
        let settings = Settings {
            ignore_punctuation,
            ..Settings::default()
        };
        let mut count = 0;
        let mut previous = Vec::new();
        let mut previous_key: [Vec<u16>; 3] = Default::default();
        for line in data
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let mut current = Vec::new();
            let (points, comment) = line.split_once(';').unwrap();
            let mut levels = comment.rsplit_once('[').unwrap().1.split('|');
            let key = std::array::from_fn(|_| {
                levels
                    .next()
                    .unwrap()
                    .split_ascii_whitespace()
                    .map(|item| u16::from_str_radix(item, 16).unwrap())
                    .collect()
            });
            for point in points.split_ascii_whitespace() {
                let point = CodePoint::new(u32::from_str_radix(point, 16).unwrap()).unwrap();
                current.extend_from_slice(point.encode(&mut [0; 2]));
            }
            assert_eq!(
                order(settings, &previous, &current),
                previous_key.cmp(&key),
                "{name} #{count}: {previous:X?} vs {current:X?}"
            );
            previous = current;
            previous_key = key;
            count += 1;
        }
        assert_eq!(count, if name == "SHIFTED" { 227_809 } else { 206_298 });
    }
}

/// Case weights must ignore primary ignorables. Accent differences take
/// priority over case differences unless sensitivity is case-only.
#[test]
fn sensitivity() {
    for case_first in [CaseFirst::False, CaseFirst::Lower, CaseFirst::Upper] {
        let lower = if case_first == CaseFirst::Upper {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        for (sensitivity, case, accent) in [
            (Sensitivity::Base, Ordering::Equal, Ordering::Equal),
            (Sensitivity::Accent, Ordering::Equal, Ordering::Less),
            (Sensitivity::Case, lower, Ordering::Equal),
            (Sensitivity::Variant, lower, Ordering::Less),
        ] {
            let settings = Settings {
                case_first,
                sensitivity,
                ..Settings::default()
            };
            check(settings, "a", "A", case);
            check(settings, "a", "á", accent);
            check(settings, "é", "e\u{301}", Ordering::Equal);
            check(settings, "d", "a", Ordering::Greater);
            check(
                settings,
                "a\u{304}\u{327}",
                "a\u{327}\u{304}",
                Ordering::Equal,
            );
            check(settings, "각", "\u{1100}\u{1161}\u{11a8}", Ordering::Equal);
        }
    }
}

/// Punctuation shifting, discontiguous contractions, expansions, search
/// contractions and lone-surrogate implicit weights stay distinct.
#[test]
fn mappings() {
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    check(base, "æ", "ae", Ordering::Equal);
    check(
        Settings {
            sensitivity: Sensitivity::Case,
            ..base
        },
        "⼀",
        "一",
        Ordering::Equal,
    );
    check(base, "и\u{327}\u{306}", "и", Ordering::Greater);
    check(base, "и\u{301}\u{306}", "и", Ordering::Equal);
    check(base, "l·", "l", Ordering::Equal);
    // CLDR 48.2 root search inherits the secondary weight of L + middle dot.
    let search = Settings {
        order: Order::search(Locale::English),
        ..base
    };
    check(search, "l·", "l", Ordering::Equal);
    check(
        Settings {
            sensitivity: Sensitivity::Accent,
            ..search
        },
        "l·",
        "l",
        Ordering::Greater,
    );
    let shifted = Settings {
        ignore_punctuation: true,
        ..Settings::default()
    };
    check(shifted, "a-\u{301}! b", "ab", Ordering::Equal);
    check(shifted, "a+b", "ab", Ordering::Less);
    assert_eq!(order(base, &[0xd800], &[0xd801]), Ordering::Less);
    assert_eq!(
        order(base, &[0xd83d, 0xde01], &[0xd83d, 0x20, 0xde01]),
        Ordering::Less
    );
}

/// CLDR search groups Arabic variants by base letter and distinguishes
/// their presentation forms at tertiary strength. Tatweel and phinthu
/// acquire secondary weights without changing the default sort.
#[test]
fn arabic_and_thai_search() {
    let settings = Settings {
        order: Order::search(Locale::English),
        ..Settings::default()
    };
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    let accent = Settings {
        sensitivity: Sensitivity::Accent,
        ..settings
    };
    for (left, right) in [
        ("ا", "آ"),
        ("آ", "أ"),
        ("أ", "إ"),
        ("و", "ؤ"),
        ("ي", "ئ"),
        ("ئ", "ى"),
        ("ه", "ة"),
        ("", "ـ"),
        ("ـ", "ฺ"),
    ] {
        check(base, left, right, Ordering::Equal);
        check(accent, left, right, Ordering::Less);
    }
    check(settings, "أ", "ا\u{654}", Ordering::Equal);
    check(settings, "أ\u{650}", "ا\u{650}\u{654}", Ordering::Equal);
    check(accent, "أ", "ﺄ", Ordering::Equal);
    check(settings, "أ", "ﺄ", Ordering::Less);
    check(settings, "ﺄ", "ﺃ", Ordering::Less);
    check(Settings::default(), "", "ـ", Ordering::Equal);
}

/// Complex jamos expand in search even in Hangul syllables. The
/// not-equal symbol acquires a primary between equals and greater-than.
#[test]
fn korean_and_symbol_search() {
    let settings = Settings {
        order: Order::search(Locale::English),
        ..Settings::default()
    };
    for (left, right) in [("각", "가ᄀ"), ("깨", "ᄀ가ᅵ"), ("ᆳ", "ᄅᄉ"), ("ᅰ", "ᅮᅥᅵ")]
    {
        check(settings, left, right, Ordering::Equal);
        assert_ne!(
            order(Settings::default(), &units(left), &units(right)),
            Ordering::Equal
        );
    }
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    check(base, "=", "≠", Ordering::Less);
    check(base, "≠", ">", Ordering::Less);
    check(base, "=\u{338}", "≠", Ordering::Equal);
    check(
        Settings {
            order: Order::sort(Locale::English),
            ..base
        },
        "=",
        "≠",
        Ordering::Equal,
    );
}

/// EOR resets can insert new distinctions within an earlier sequence.
/// A digraph must sort between its anchor and the next previous variant.
#[test]
fn european_order() {
    let settings = Settings {
        order: Order::new(Locale::English, Usage::SortBy(Collation::Eor)).unwrap(),
        ..Settings::default()
    };
    for (a, b) in [
        ("a", "ᴀ"),
        ("ᴀ", "ⱥ"),
        ("dʑ", "ʥ"),
        ("ʥ", "dɀ"),
        ("ʤ", "dǯ"),
        ("ae", "ᴂ"),
    ] {
        check(settings, a, b, Ordering::Less);
        check(
            Settings {
                sensitivity: Sensitivity::Base,
                ..settings
            },
            a,
            b,
            Ordering::Equal,
        );
    }
    check(settings, "ʔ", "", Ordering::Equal);
    check(settings, "ǯ", "ʒ\u{30c}", Ordering::Equal);
    check(settings, "й", "ҋ", Ordering::Less);
    check(settings, "ⱥ", "Ⱥ", Ordering::Less);
    check(
        Settings {
            sensitivity: Sensitivity::Accent,
            ..settings
        },
        "ⱥ",
        "Ⱥ",
        Ordering::Equal,
    );
    check(
        Settings {
            sensitivity: Sensitivity::Case,
            case_first: CaseFirst::Upper,
            ..settings
        },
        "ⱥ",
        "Ⱥ",
        Ordering::Greater,
    );
}

/// Emoji contractions match their longest complete prefix. Truncated
/// sequences and variation selectors preserve all unconsumed input.
#[test]
fn emoji_order() {
    let settings = Settings {
        order: Order::new(Locale::English, Usage::Locale(Collation::Emoji)).unwrap(),
        ..Settings::default()
    };
    for (a, b) in [
        ("😀", "🙂"),
        ("🏳", "🏳️‍🌈"),
        ("🆒", "🆙"),
        ("0️⃣", "0"),
        ("👍", "£"),
        ("🧔🏻‍♂️", "🧔🏼‍♂️"),
        ("👍🏻", "👍🏽"),
    ] {
        check(settings, a, b, Ordering::Less);
    }
    for (a, b) in [
        ("🏳‍🌈", "🏳️‍🌈"),
        ("🏳\u{fe0f}\u{200d}", "🏳"),
        ("🏳‍🔥", "🏳🔥"),
        ("#⃣", "#️⃣"),
        ("👩🏻‍🤝‍👩🏻", "👭🏻"),
    ] {
        check(settings, a, b, Ordering::Equal);
    }
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    check(base, "🧔🏻‍♂️", "🧔🏼‍♂️", Ordering::Equal);
    check(
        Settings {
            numeric: true,
            ..base
        },
        "0️⃣",
        "0",
        Ordering::Equal,
    );
}

/// Numeric collation uses significant digits across scripts and astral
/// code points, with no machine integer or arbitrary run-length limit.
#[test]
fn numbers() {
    let settings = Settings {
        numeric: true,
        ..Settings::default()
    };
    check(settings, "x00٢𝟛", "x23", Ordering::Equal);
    check(settings, "0", "000", Ordering::Equal);
    check(settings, "file9", "file10", Ordering::Less);
    check(settings, "109", "111", Ordering::Less);
    check(
        settings,
        &"9".repeat(1000),
        &format!("1{}", "0".repeat(1000)),
        Ordering::Less,
    );
    check(Settings::default(), "file9", "file10", Ordering::Greater);
    // Unicode 17 places the Saudi riyal just before the decimal digits.
    check(settings, "\u{20c1}", "1", Ordering::Less);
    check(Settings::default(), "\u{20c1}", "1", Ordering::Less);
}

/// Sinhala special groups precede its reordered scripts. Search and the
/// inherited root sort specializations leave those scripts in root order.
#[test]
fn sinhala_scripts() {
    let si = Locale::Sinhala;
    for order in [
        Order::sort(si),
        Order::new(si, Usage::SortBy(Collation::Dictionary)).unwrap(),
    ] {
        let settings = Settings {
            order,
            numeric: true,
            ..Settings::default()
        };
        let sequence = [
            "€", "2", "10", "අ", "ඖ", "ං", "ඃ", "ක", "ॐ", "ক", "ਕ", "ક", "କ", "க", "క", "ಕ", "ക",
            "a", "ꯀ",
        ];
        for (&a, &b) in sequence.iter().zip(&sequence[1..]) {
            check(settings, a, b, Ordering::Less);
        }
        check(settings, "෨", "02", Ordering::Equal);
        check(settings, "කෝ", "කෝ", Ordering::Equal);
    }
    for order in [
        Order::search(si),
        Order::new(si, Usage::Locale(Collation::Emoji)).unwrap(),
        Order::new(si, Usage::Locale(Collation::Eor)).unwrap(),
    ] {
        let settings = Settings {
            order,
            ..Settings::default()
        };
        check(settings, "අ", "a", Ordering::Greater);
        check(settings, "अ", "අ", Ordering::Less);
    }
}

/// Arabic hamza forms differ by secondary weight while diacritics and
/// ligature forms can differ only at tertiary strength.
#[test]
fn arabic_strengths() {
    let settings = Settings {
        order: Order::sort(Locale::Arabic),
        ..Settings::default()
    };
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..settings
    };
    let accent = Settings {
        sensitivity: Sensitivity::Accent,
        ..settings
    };
    let chain = ["ء", "أ", "ؤ", "إ", "ئ", "ى\u{655}", "ا"];
    for (&a, &b) in chain.iter().zip(&chain[1..]) {
        check(base, a, b, Ordering::Equal);
        check(accent, a, b, Ordering::Less);
    }
    for (a, b) in [("", "َ"), ("َ", "ِ"), ("بسم الله الرحمن الرحيم", "﷽")] {
        check(accent, a, b, Ordering::Equal);
        check(settings, a, b, Ordering::Less);
    }
    check(settings, "أ", "ا\u{654}", Ordering::Equal);
    check(settings, "ی", "ى", Ordering::Less);
    check(settings, "َب", "بَ", Ordering::Greater);
    let shifted = Settings {
        ignore_punctuation: true,
        ..settings
    };
    check(shifted, "؟ـَ", "؟ـ", Ordering::Equal);
    check(shifted, "؟ـَ", "", Ordering::Equal);
    check(settings, "9", "ء", Ordering::Less);
    check(settings, "ء", "a", Ordering::Less);
    check(settings, "a", "ܐ", Ordering::Less);
    check(settings, "\u{200e}ا", "ا", Ordering::Equal);
}

/// Each adjacent pair in a Korean reading has the same primary weights
/// and increasing secondary weights, including two- and three-Jamo resets.
#[test]
fn korean_readings() {
    let secondary = Settings {
        order: Order::sort(Locale::Korean),
        sensitivity: Sensitivity::Accent,
        ..Settings::default()
    };
    let primary = Settings {
        sensitivity: Sensitivity::Base,
        ..secondary
    };
    let xml = fs::read_to_string(env::var_os("KOREAN").unwrap()).unwrap();
    let section = xml.split_once("[reorder Hang Hani]").unwrap().1;
    let rules = section.split_once("]]></cr>").unwrap().0;
    let mut count = 0;
    for line in rules.lines() {
        let Some(line) = line.trim().strip_prefix('&') else {
            continue;
        };
        let (reading, list) = line.split_once("<<").unwrap();
        let mut previous = reading.to_owned();
        for letter in list.trim_start_matches('*').chars() {
            let current = letter.to_string();
            check(primary, reading, &current, Ordering::Equal);
            check(secondary, &previous, &current, Ordering::Less);
            previous = current;
            count += 1;
        }
    }
    assert_eq!(count, 7476);
}

/// Every adjacent pair in each full CLDR order stays distinct, including
/// supplementary ideographs and characters with explicit root mappings.
#[test]
fn chinese_orders() {
    let xml = fs::read_to_string(env::var_os("CHINESE").unwrap()).unwrap();
    for (collation, count) in [
        (Collation::Pinyin, 44_470),
        (Collation::Stroke, 102_037),
        (Collation::Zhuyin, 41_309),
    ] {
        let settings = Settings {
            order: Order::new(Locale::Chinese, Usage::SortBy(collation)).unwrap(),
            sensitivity: Sensitivity::Base,
            ..Settings::default()
        };
        let header = format!("<collation type='{}'>", collation.name());
        let section = xml
            .split_once(&header)
            .unwrap()
            .1
            .split_once("]]></cr>")
            .unwrap()
            .0;
        let mut seen = BTreeSet::new();
        let mut next = None;
        // When a rule assigns a character twice, its last position wins.
        for line in section.lines().rev() {
            let Some(sequence) = line.trim().strip_prefix("<*") else {
                continue;
            };
            let sequence = sequence.split('#').next().unwrap().trim();
            for c in sequence.chars().rev() {
                if !seen.insert(c) {
                    continue;
                }
                if let Some(following) = next {
                    check(
                        settings,
                        c.encode_utf8(&mut [0; 4]),
                        char::encode_utf8(following, &mut [0; 4]),
                        Ordering::Less,
                    );
                }
                next = Some(c);
            }
        }
        assert_eq!(seen.len(), count);
    }
}

/// Multi-character index markers and exceptional word readings compare
/// at their prescribed positions without losing truncated prefixes.
#[test]
fn chinese_contexts() {
    let standard = Settings {
        order: Order::sort(Locale::Chinese),
        ..Settings::default()
    };
    check(standard, "\u{fdd0}A", "吖", Ordering::Less);
    check(standard, "\u{fdd0}", "吖", Ordering::Greater);
    check(standard, "𣐯", "重庆", Ordering::Less);
    check(standard, "弞", "沈阳", Ordering::Less);
    check(standard, "銺", "藏文", Ordering::Less);
    check(standard, "重", "大", Ordering::Greater);
    check(standard, "重庆", "大", Ordering::Less);
    check(standard, "ê\u{301}", "ế", Ordering::Equal);
    check(standard, "e\u{302}", "ê", Ordering::Equal);
    // A lower combining class does not block either part of the
    // circumflex plus acute contraction (UTS #10 WF5 and S2.1).
    check(
        standard,
        "ế\u{316}",
        "e\u{316}\u{302}\u{301}",
        Ordering::Equal,
    );
    check(standard, "ế", "ế\u{316}", Ordering::Less);
    check(standard, "ê\u{304}", "ế\u{316}", Ordering::Less);
    let stroke = Settings {
        order: Order::sort(Locale::TraditionalChinese),
        ..standard
    };
    check(stroke, "\u{fdd0}\u{2801}", "一", Ordering::Less);
    check(stroke, "一", "⼀", Ordering::Less);
    check(stroke, "ㄅ", "a", Ordering::Less);
    check(stroke, "a", "ꀀ", Ordering::Less);
}

/// Unihan follows the full radical-stroke order across block boundaries.
/// Some radical index markers refer to a different ideograph than their name.
#[test]
fn unihan_order() {
    let data = fs::read_to_string(env::var_os("FRACTIONAL").unwrap()).unwrap();
    let mut points = Vec::new();
    for line in data.lines().filter(|line| line.starts_with("[radical ")) {
        if line == "[radical end]" {
            break;
        }
        let (_, series) = line.split_once(':').unwrap();
        let mut range = false;
        for c in series.strip_suffix(']').unwrap().chars() {
            if c == '-' {
                range = true;
            } else if range {
                let start = points.pop().unwrap();
                points.extend(start..=c);
                range = false;
            } else {
                points.push(c);
            }
        }
        assert!(!range);
    }
    assert_eq!(points.len(), 101_996);
    let settings = Settings {
        order: Order::new(Locale::Korean, Usage::SortBy(Collation::Unihan)).unwrap(),
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    for pair in points.windows(2) {
        check(
            settings,
            pair[0].encode_utf8(&mut [0; 4]),
            pair[1].encode_utf8(&mut [0; 4]),
            Ordering::Less,
        );
    }
    for locale in [Locale::Chinese, Locale::Japanese, Locale::Korean] {
        let settings = Settings {
            order: Order::new(locale, Usage::Locale(Collation::Unihan)).unwrap(),
            ..Settings::default()
        };
        check(settings, "\u{fdd0}幺", "乡", Ordering::Equal);
        check(settings, "\u{fdd0}爿", "丬", Ordering::Equal);
        check(settings, "\u{fdd0}", "一", Ordering::Greater);
        check(settings, "⼀", "一", Ordering::Greater);
        check(settings, "㍻", "平成", Ordering::Greater);
        check(settings, "𠀀", "中", Ordering::Less);
        check(settings, "豈", "豈", Ordering::Equal);
    }
}

/// Korean leading-consonant search distinguishes vowels and codas only
/// after the primary level. Repeated leading Jamo match overlapping prefixes.
#[test]
fn leading_jamo() {
    let variant = Settings {
        order: Order::new(Locale::Korean, Usage::Locale(Collation::Jamo)).unwrap(),
        numeric: true,
        ignore_punctuation: true,
        ..Settings::default()
    };
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..variant
    };
    for syllable in '가'..='힣' {
        let start = (u32::from(syllable) - 0xac00) / 588;
        let lead = char::from_u32(0x1100 + start).unwrap();
        check(
            base,
            syllable.encode_utf8(&mut [0; 4]),
            lead.encode_utf8(&mut [0; 4]),
            Ordering::Equal,
        );
    }
    for (single, compound, compatibility) in [
        ("ᄀ", "ᄁ", "ㄲ"),
        ("ᄃ", "ᄄ", "ㄸ"),
        ("ᄇ", "ᄈ", "ㅃ"),
        ("ᄉ", "ᄊ", "ㅆ"),
        ("ᄌ", "ᄍ", "ㅉ"),
    ] {
        check(variant, &single.repeat(2), compound, Ordering::Equal);
        check(variant, compound, compatibility, Ordering::Less);
        check(base, single, compatibility, Ordering::Equal);
        let mut run = single.to_owned();
        for _ in 1..12 {
            let longer = format!("{run}{single}");
            check(base, &longer, single, Ordering::Equal);
            check(variant, &longer, &run, Ordering::Greater);
            run = longer;
        }
        check(base, &run, &format!("{compound}{single}"), Ordering::Less);
        for gap in ["-", "ᅡ", "\u{300}", "\u{200d}", "02", "𠀀"] {
            let left = format!("{single}{gap}{single}");
            let right = format!("{single}{gap}");
            check(base, &left, &right, Ordering::Greater);
        }
    }
}

/// Danish and Norwegian place aa with å at primary strength.
/// Finnish distinguishes v and w in its standard order only.
#[test]
fn nordic_orders() {
    for locale in [
        Locale::Danish,
        Locale::Norwegian,
        Locale::Bokmal,
        Locale::Nynorsk,
    ] {
        for order in [Order::sort(locale), Order::search(locale)] {
            let settings = Settings {
                order,
                ..Settings::default()
            };
            check(settings, "z", "æ", Ordering::Less);
            check(settings, "æ", "ø", Ordering::Less);
            check(settings, "ø", "å", Ordering::Less);
            check(settings, "å", "aa", Ordering::Less);
            check(settings, "a\u{316}\u{30a}", "å\u{316}", Ordering::Equal);
            let base = Settings {
                sensitivity: Sensitivity::Base,
                ..settings
            };
            check(base, "Aa", "Å", Ordering::Equal);
            check(base, "þ", "th", Ordering::Equal);
            check(base, "a-a", "aa", Ordering::Less);
        }
    }
    let base = Settings {
        order: Order::sort(Locale::Finnish),
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    check(base, "v", "w", Ordering::Less);
    check(base, "å", "ä", Ordering::Less);
    check(base, "ä", "ö", Ordering::Less);
    let trad = Settings {
        order: Order::new(Locale::Finnish, Usage::SortBy(Collation::Traditional)).unwrap(),
        ..base
    };
    check(trad, "v", "w", Ordering::Equal);
    check(trad, "õ", "ö", Ordering::Equal);
}

/// Each visit to either input can be interrupted. Insufficient scratch
/// aborts the comparison before returning any ordering.
#[test]
fn cancellation_and_capacity() {
    interrupted(Order::sort(Locale::Maltese), "ċgħgĦĠħĦ");
    interrupted(Order::search(Locale::Danish), "aaAAæøŰÞ");
    interrupted(
        Order::new(Locale::Korean, Usage::SortBy(Collation::Jamo)).unwrap(),
        "ᄀᄀᄀᄀ각ㄲ깎",
    );
    interrupted(
        Order::new(Locale::Japanese, Usage::Locale(Collation::Unihan)).unwrap(),
        "\u{fdd0}幺𠀀㋿あー",
    );
    interrupted(Order::sort(Locale::Chinese), "𣐯重庆ế⼀a");
    interrupted(Order::sort(Locale::TraditionalChinese), "\u{fdd0}⠁一㈠ㄅ");
    interrupted(
        Order::new(Locale::Chinese, Usage::Locale(Collation::Zhuyin)).unwrap(),
        "ㄅ略ˇ",
    );
    interrupted(Order::sort(Locale::Korean), "가角伽佳韓國a");
    interrupted(Order::search(Locale::Korean), "ᆗᅴᅮᇺᄀᄂ");
    interrupted(Order::sort(Locale::Arabic), "أَ﷽ءَا");
    interrupted(
        Order::new(Locale::Lingala, Usage::Locale(Collation::Phonetic)).unwrap(),
        "ngḅ-NgBɔ",
    );
    interrupted(
        Order::new(Locale::Sinhala, Usage::SortBy(Collation::Dictionary)).unwrap(),
        "ඥජ්ඤ෨aक",
    );
    let emoji = Order::new(Locale::English, Usage::SortBy(Collation::Emoji)).unwrap();
    interrupted(emoji, "и\u{327}\u{306}0٢𝟛-ß각🏳️‍🌈🏳\u{fe0f}\u{200d}");
    interrupted(
        Order::sort(Locale::Japanese),
        "がゝぱー亜㋿きゝ\u{334}\u{3099}α",
    );
}

fn interrupted(order: Order, data: &str) {
    let settings = Settings {
        numeric: true,
        ignore_punctuation: true,
        order,
        ..Settings::default()
    };
    let text = units(data);
    let size = capacity::<()>(&text, &text, || Ok(())).unwrap();
    let mut scratch = vec![0; size];
    assert_eq!(
        compare::<()>(settings, &text, &text, &mut scratch[..size - 1], || Ok(())),
        Err(Fault::Capacity)
    );
    let mut steps = 0;
    assert_eq!(
        compare::<()>(settings, &text, &text, &mut scratch, || {
            steps += 1;
            Ok(())
        }),
        Ok(Ordering::Equal)
    );
    assert!(steps > size);
    for stop in 0..steps {
        let mut remaining = stop;
        assert_eq!(
            compare::<()>(settings, &text, &text, &mut scratch, || {
                if remaining == 0 {
                    return Err(Fault::Cancelled);
                }
                remaining -= 1;
                Ok(())
            }),
            Err(Fault::Cancelled)
        );
    }
}

/// Snapshot tags distinguish explicit options from retained keywords.
/// Unknown tags and a known order for the wrong locale are not defaults.
#[test]
fn retained_collation_tags() {
    for (tag, usage) in [
        (0, Usage::Sort),
        (1, Usage::Search),
        (18, Usage::SortBy(Collation::Stroke)),
        (19, Usage::Locale(Collation::Stroke)),
        (24, Usage::SortBy(Collation::Jamo)),
        (25, Usage::Locale(Collation::Jamo)),
    ] {
        assert_eq!(Usage::from_tag(tag), Some(usage));
        assert_eq!(usage.tag(), tag);
    }
    assert_eq!(Usage::from_tag(u8::MAX), None);
    let locale = Usage::Locale(Collation::Stroke);
    assert_eq!(Order::new(Locale::English, locale), None);
    assert_eq!(
        Order::new(Locale::TraditionalChinese, locale)
            .unwrap()
            .usage(),
        locale
    );
}

/// Every shorter writer must report failure without touching adjacent storage.
#[test]
fn retained_keyword_capacity() {
    let order = Order::new(Locale::TraditionalChinese, Usage::Locale(Collation::Stroke)).unwrap();
    let options = Options {
        settings: Settings {
            order,
            case_first: CaseFirst::Upper,
            ..Settings::default()
        },
        retain_case_first: true,
        retain_numeric: true,
    };
    let expected = units("zh-Hant-u-co-stroke-kf-upper-kn-false");
    assert!(Options::LOCALE_WIDTH >= expected.len());
    for capacity in 0..=expected.len() {
        let mut output = [0xffff; Options::LOCALE_WIDTH + 1];
        let mut writer = Writer::new(&mut output[..capacity]);
        let result = options.write_locale(&mut writer);
        let written = capacity - writer.remaining();
        if capacity == expected.len() {
            result.unwrap();
            assert_eq!(written, expected.len());
        } else {
            assert_eq!(result, Err(std::fmt::Error));
        }
        assert_eq!(&output[..written], &expected[..written]);
        assert!(output[written..].iter().all(|&u| u == 0xffff));
    }
}

/// Failed and successful Tibetan extensions must process a run in linear time.
#[test]
fn tibetan_run_visits() {
    let n = 512;
    for tail in [0, n] {
        let input = [vec![0x0f71; n], vec![0x0f72; tail]].concat();
        let mut visits = 0;
        let mut output = vec![0; capacity::<()>(&input, &input, || Ok(())).unwrap()];
        assert_eq!(
            compare::<()>(Settings::default(), &input, &input, &mut output, || {
                visits += 1;
                Ok(())
            })
            .unwrap(),
            Ordering::Equal
        );
        assert!(visits <= 64 * input.len(), "visited {visits} points");
    }
}
