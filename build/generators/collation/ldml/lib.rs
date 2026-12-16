//! Read relation operands and ideograph lists from pinned CLDR.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write;

pub struct Ideographs {
    points: BTreeMap<u32, u32>,
    contexts: BTreeMap<Vec<u32>, Vec<u32>>,
    adjustments: String,
}

impl Ideographs {
    /// # Panics
    /// Fails the build if the selected pinned CLDR order has changed
    /// structure or contains an unrecognized directive.
    pub fn chinese(xml: &str, kind: &str) -> Self {
        // The first matching type is the complete order, never alt='short'.
        let local = rules(xml, &format!("'{kind}'"))
            .trim_start()
            .strip_prefix("[import zh-u-co-private-pinyin]")
            .unwrap()
            .trim_start();
        let reorder = if kind == "pinyin" {
            "[reorder Hani]"
        } else {
            "[reorder Hani Bopo]"
        };
        let (tones, order) = local
            .strip_prefix(reorder)
            .unwrap()
            .split_once("&[last regular]")
            .unwrap();
        let mut adjustments = tones.to_owned();
        let mut phrases = BTreeMap::new();
        let lines = || {
            order
                .lines()
                .map(|line| line.split('#').next().unwrap().trim())
        };
        // Pinyin inserts exceptional word readings after particular
        // ideographs. Reserve those places before numbering the full list.
        for line in lines().filter(|line| line.starts_with('&')) {
            if line.contains("<<<") {
                writeln!(adjustments, "{line}").unwrap();
                continue;
            }
            let (reset, value) = line.strip_prefix('&').unwrap().split_once('<').unwrap();
            let (word, extension) = value.split_once('/').unwrap();
            let key: Vec<_> = word.chars().map(u32::from).collect();
            assert_eq!(key.len(), 2);
            assert_eq!(key[1], single(extension));
            assert!(phrases.insert(single(reset), key).is_none());
        }
        let mut points = BTreeMap::new();
        let mut contexts = BTreeMap::new();
        let mut ordinal = 0u32;
        let mut words = Vec::new();
        for line in lines().filter(|line| !line.is_empty() && !line.starts_with('&')) {
            if let Some(list) = line.strip_prefix("<*") {
                for point in list.chars().map(u32::from) {
                    // A later relation replaces the earlier mapping.
                    points.insert(point, ordinal);
                    ordinal += 1;
                    if let Some(key) = phrases.remove(&point) {
                        words.push((key, ordinal));
                        ordinal += 1;
                    }
                }
            } else {
                let (marker, rest) = operand(line.strip_prefix('<').unwrap());
                assert!(rest.is_empty());
                let key: Vec<_> = marker.chars().map(u32::from).collect();
                assert_eq!(key.len(), 2);
                assert_eq!(key[0], 0xfdd0);
                assert!(contexts.insert(key, vec![ordinal]).is_none());
                ordinal += 1;
            }
        }
        assert!(phrases.is_empty());
        for (key, first) in words {
            let second = points[&key[1]];
            assert!(contexts.insert(key, vec![first, second]).is_none());
        }
        let counts = match kind {
            "pinyin" => (44_470, 26),
            "stroke" => (102_037, 53),
            "zhuyin" => (41_309, 36),
            _ => panic!("unknown Chinese collation order in CLDR"),
        };
        assert_eq!((points.len(), contexts.len()), counts);
        Self {
            points,
            contexts,
            adjustments,
        }
    }

    /// Lines and ranges in the UTS #35 fractional data give the radical-stroke
    /// order. Index contractions come from the corresponding root rules.
    ///
    /// # Panics
    /// Fails the build if the pinned inventory, ordering syntax or
    /// consistency between index markers and radical endpoints changes.
    pub fn unihan(fractional: &str, root: &str) -> Self {
        let mut points = BTreeMap::new();
        let mut contexts = BTreeMap::new();
        let mut resets = rules(root, "\"private-unihan\"")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let (data, _) = fractional.split_once("[radical end]").unwrap();
        for row in data.lines().filter_map(|s| s.strip_prefix("[radical ")) {
            let (label, list) = row.strip_suffix(']').unwrap().split_once(':').unwrap();
            let number = label.split_once('=').unwrap().0.parse::<usize>().unwrap();
            assert_eq!(number, contexts.len() + 1);
            let reset = resets.next().unwrap().strip_prefix('&').unwrap();
            let (anchor, suffix) = reset.split_once('=').unwrap();
            let (marker, rest) = operand(suffix);
            assert!(rest.starts_with('#'));
            let key: Vec<_> = marker.chars().map(u32::from).collect();
            assert_eq!(key.len(), 2);
            assert_eq!(key[0], 0xfdd0);
            let index = u32::try_from(points.len()).unwrap();
            assert!(contexts.insert(key, vec![index]).is_none());
            let mut chars = list.chars().peekable();
            assert_eq!(single(anchor), u32::from(*chars.peek().unwrap()));
            while let Some(start) = chars.next() {
                let end = if chars.next_if_eq(&'-').is_some() {
                    chars.next().unwrap()
                } else {
                    start
                };
                assert!(start <= end);
                for point in u32::from(start)..=u32::from(end) {
                    let index = u32::try_from(points.len()).unwrap();
                    assert!(points.insert(point, index).is_none());
                }
            }
        }
        assert!(resets.next().is_none());
        assert_eq!((points.len(), contexts.len()), (101_996, 214));
        Self {
            points,
            contexts,
            adjustments: String::new(),
        }
    }

    pub fn points(&self) -> &BTreeMap<u32, u32> {
        &self.points
    }

    pub fn contexts(&self) -> &BTreeMap<Vec<u32>, Vec<u32>> {
        &self.contexts
    }

    pub fn adjustments(&self) -> &str {
        &self.adjustments
    }
}

fn single(text: &str) -> u32 {
    let mut chars = text.chars();
    let point = chars.next().unwrap();
    assert!(chars.next().is_none());
    u32::from(point)
}

/// Quoted sections may enclose operators or be interleaved with unquoted
/// text. CLDR uses escaped Unicode units on both sides of quotation marks.
///
/// # Panics
/// Fails the build on invalid Unicode escapes or unterminated quotes.
pub fn operand(mut text: &str) -> (String, &str) {
    let mut value = String::new();
    let mut quoted = false;
    let mut used = 0;
    while let Some(c) = text.chars().next() {
        if !quoted && matches!(c, '<' | '=' | '#') {
            break;
        }
        text = &text[c.len_utf8()..];
        if c == '\'' {
            if let Some(tail) = text.strip_prefix('\'') {
                value.push('\'');
                used = value.len();
                text = tail;
            } else {
                quoted = !quoted;
            }
        } else if c == '\\' {
            if let Some(escape) = text.strip_prefix('u') {
                let (code, next) = escape.split_at(4);
                value.push(char::from_u32(hex(code)).unwrap());
                text = next;
            } else {
                text = text.strip_prefix('\\').unwrap();
                value.push('\\');
            }
            used = value.len();
        } else {
            value.push(c);
            if quoted || !pattern_space(c) {
                used = value.len();
            }
        }
    }
    assert!(!quoted);
    value.truncate(used);
    (value, text)
}

/// # Panics
/// Fails the build when a named tailoring is absent from the pinned XML.
pub fn rules<'a>(xml: &'a str, kind: &str) -> &'a str {
    let (_, xml) = xml.split_once(&format!("<collation type={kind}")).unwrap();
    let (_, xml) = xml.split_once("<cr><![CDATA[").unwrap();
    let (rules, _) = xml.split_once("]]></cr>").unwrap();
    rules
}

/// LDML separates unquoted relation tokens with Unicode `Pattern_White_Space`.
pub fn pattern_space(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ' | '\u{85}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{2029}')
}

/// # Panics
/// Fails the build on malformed hexadecimal data in a pinned input.
pub fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap()
}
