//! Compile DUCET, the CLDR root order and locale tailorings into sparse prefix tries.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use jillclimb_collator_style::Tailoring;
use jillclimb_ldml::{Ideographs, hex, operand, pattern_space, rules};
use jillclimb_normalize::Form;
use jillclimb_wide_primary::{HAN, JIS_LEAD, Wide};

const COMMON_SECONDARY: Rank = Rank(0x20, 0);
const COMMON_TERTIARY: Rank = Rank(2, 0);

#[derive(Default)]
struct Table {
    entries: BTreeMap<Vec<u32>, Vec<Element>>,
    repeats: BTreeSet<u32>,
}

impl Table {
    fn parse(allkeys: &str) -> Self {
        assert!(allkeys.lines().any(|line| line == "@version 17.0.0"));
        let mut entries = BTreeMap::new();
        for line in allkeys.lines() {
            let line = line.split('#').next().unwrap().trim();
            // The runtime derives implicit weights for the assigned points
            // in each siniform range according to UTS #10 table 16.
            if line.is_empty() || line == "@version 17.0.0" || line.starts_with("@implicitweights ")
            {
                continue;
            }
            let (points, text) = line.split_once(';').unwrap();
            let key = points.split_ascii_whitespace().map(hex).collect();
            let mut weights = Vec::new();
            for text in text.trim().split_terminator(']') {
                let (variable, fields) = if let Some(suffix) = text.strip_prefix("[*") {
                    (true, suffix)
                } else {
                    (false, text.strip_prefix("[.").unwrap())
                };
                let mut fields = fields.split('.').map(hex);
                let primary = u16::try_from(fields.next().unwrap()).unwrap();
                let secondary = u16::try_from(fields.next().unwrap()).unwrap();
                let tertiary = u16::try_from(fields.next().unwrap()).unwrap();
                assert!(fields.next().is_none());
                weights.push(Element {
                    primary: Rank(primary, 0),
                    secondary: Rank(secondary, 0),
                    tertiary: Rank(tertiary, 0),
                    variable,
                    ducet_variable: false,
                    // UTS #35 "Case Parameters" for untailored mappings.
                    case: if matches!(tertiary, 0x08..=0x0c | 0x0e | 0x11 | 0x12 | 0x1d) {
                        Case::Upper
                    } else {
                        Case::Lower
                    },
                });
            }
            assert!(!weights.is_empty() && entries.insert(key, weights).is_none());
        }
        Self {
            entries,
            ..Self::default()
        }
    }

    /// CLDR adds Tibetan contractions and two noncharacters to DUCET.
    /// Keep whole prefixes for those overrides so longest-match lookup
    /// sees every alternative. Verify all shared significant weights.
    fn share_ducet(&mut self, ducet: Self) -> Self {
        let prefixes: BTreeSet<_> = self
            .entries
            .keys()
            .filter(|k| !ducet.entries.contains_key(*k))
            .map(|k| k[0])
            .collect();
        let mut overrides = Self::default();
        self.entries.retain(|key, entry| {
            if prefixes.contains(&key[0]) {
                overrides.entries.insert(key.clone(), entry.clone());
                ducet.entries.contains_key(key)
            } else {
                true
            }
        });
        assert_eq!(self.entries.len(), ducet.entries.len());
        for (key, weights) in ducet.entries {
            // DUCET maps the three-point Tibetan contractions without
            // assigning separate weights to their two-point prefixes.
            for end in 2..key.len() {
                self.entries.entry(key[..end].to_vec()).or_default();
            }
            let mut entries = weights.into_iter();
            for cldr in self.entries.get_mut(&key).unwrap() {
                let entry = entries.next().unwrap();
                assert_eq!(cldr.primary, entry.primary);
                assert_eq!(cldr.secondary, entry.secondary);
                assert_eq!(cldr.tertiary, entry.tertiary);
                cldr.ducet_variable = entry.variable;
            }
            for extra in entries {
                assert_eq!(extra.primary, Rank(0, 0));
                assert_eq!(extra.secondary, Rank(0, 0));
                assert_eq!(extra.tertiary, Rank(0, 0));
                assert!(!extra.variable);
            }
        }
        overrides
    }

    fn tailor(&self, rules: &str) -> Self {
        let mut table = Self::default();
        let mut suppressed = BTreeSet::new();
        let mut contexts = BTreeMap::new();
        let mut weights = Vec::new();
        for line in rules.lines() {
            let mut text = line.trim_matches(pattern_space);
            if matches!(text, "[normalization on]" | "[alternate shifted]") {
                continue;
            }
            if let Some(set) = text.strip_prefix("[suppressContractions [") {
                suppress(&mut suppressed, set.strip_suffix("]]").unwrap());
                continue;
            }
            while !text.is_empty() && !text.starts_with('#') {
                let op = ["&", "<<<<", "<<<", "<<", "<", "="]
                    .into_iter()
                    .find(|op| text.starts_with(op))
                    .unwrap();
                let rest = text.strip_prefix(op).unwrap();
                let each = rest.starts_with('*');
                let rest = rest
                    .strip_prefix('*')
                    .unwrap_or(rest)
                    .trim_start_matches(pattern_space);
                let literal = rest.starts_with('\'');
                let (operand, rest) = operand(rest);
                text = rest.trim_start_matches(pattern_space);
                let value = operand.as_str();
                assert!(!value.is_empty());
                if op == "&" {
                    weights = self.anchor(&table, value);
                    continue;
                }
                let (value, extension) =
                    if !literal && let Some((key, extra)) = value.split_once('/') {
                        assert!(!each && !key.is_empty() && !extra.is_empty());
                        (key, self.expand(&table, &nfd(extra)))
                    } else {
                        (value, Vec::new())
                    };
                let (prefix, value) = if !literal && let Some((prefix, key)) = value.split_once('|')
                {
                    assert!(!each && !prefix.is_empty() && !key.is_empty());
                    (nfd(prefix), key)
                } else {
                    (Vec::new(), value)
                };
                let mut insert = |mut key: Vec<u32>| {
                    weights.last_mut().unwrap().advance(op, &mut table);
                    let mut tailored = weights.clone();
                    self.assign_case(&key, &mut tailored);
                    tailored.extend_from_slice(&extension);
                    if !prefix.is_empty() && prefix == key {
                        assert_eq!(key.len(), 1);
                        assert_eq!(combining_class(key[0]), 0);
                        assert!(table.repeats.insert(key[0]));
                        // A later reset to LL must see the complete expansion.
                        let mut combined = self.expand(&table, &key);
                        combined.append(&mut tailored);
                        tailored = combined;
                        key.push(key[0]);
                    } else if !prefix.is_empty() {
                        assert_eq!(combining_class(prefix[0]), 0);
                        assert_eq!(combining_class(key[0]), 0);
                        let mut path = prefix.clone();
                        path.append(&mut key);
                        key = path;
                        if let Some(length) = contexts.insert(key.clone(), prefix.len()) {
                            assert_eq!(length, prefix.len());
                        }
                    }
                    // A later rule can replace a previous mapping.
                    table.entries.insert(key, tailored);
                };
                if each {
                    for cp in value.chars() {
                        insert(nfd(cp.encode_utf8(&mut [0; 4])));
                    }
                } else {
                    insert(nfd(value));
                }
            }
        }

        self.bind_contexts(&mut table, &contexts);
        self.bind_repeats(&mut table);
        // Copy only affected first-point subtrees. This preserves untailored
        // contractions while admitting new ones on the same starting point.
        let entries = &mut table.entries;
        let mut affected: BTreeSet<u32> = entries.keys().map(|key| key[0]).collect();
        let omit = |key: &[u32]| key.len() > 1 && key.iter().any(|cp| suppressed.contains(cp));
        for key in self.entries.keys() {
            if omit(key) {
                affected.insert(key[0]);
            }
        }
        for (key, weights) in &self.entries {
            if affected.contains(&key[0]) && !omit(key) {
                entries
                    .entry(key.clone())
                    .or_insert_with(|| weights.clone());
            }
        }
        self.inherit_contexts(entries, &suppressed);
        // Incomplete edges occur in emoji sequences and inside the
        // normalized prefix of a Japanese context mapping.
        let mut missing = BTreeSet::new();
        let mut required = BTreeSet::new();
        for key in entries.keys() {
            for end in 1..key.len() {
                let prefix = &key[..end];
                if !entries.contains_key(prefix) {
                    assert!(end > 1);
                    if combining_class(key[end - 1]) == 0
                        || contexts.get(key).is_some_and(|&length| end <= length)
                    {
                        missing.insert(prefix.to_vec());
                    } else {
                        assert_ne!(combining_class(key[end]), 0);
                        required.insert(prefix.to_vec());
                    }
                }
            }
        }
        // UTS #10 WF5 requires a complete prefix before the final tone
        // mark. Inherit its expansion only if this cannot hide a contraction
        // starting at the prefix's final character (S2.1).
        for prefix in required {
            let last = *prefix.last().unwrap();
            assert!(
                !self
                    .entries
                    .keys()
                    .chain(table.entries.keys())
                    .any(|key| { key.len() > 1 && key[0] == last })
            );
            let expansion = self.expand(&table, &prefix);
            table.entries.insert(prefix, expansion);
        }
        for prefix in missing {
            table.entries.entry(prefix).or_default();
        }
        table
    }

    /// Prefix mappings can be compiled as contractions when no other
    /// contraction consumes their first character. The prefix itself keeps
    /// its final mapping, including any changes later in the rule stream.
    fn bind_contexts(&self, table: &mut Self, contexts: &BTreeMap<Vec<u32>, usize>) {
        if contexts.is_empty() {
            return;
        }
        let starts: BTreeSet<_> = contexts.keys().map(|key| key[0]).collect();
        for key in self.entries.keys().chain(table.entries.keys()) {
            assert!(key[1..].iter().all(|cp| !starts.contains(cp)));
        }
        for (key, &length) in contexts {
            // Interior prefixes must remain incomplete. A discontiguous
            // match can only extend a complete prefix plus suffix starter.
            for end in 2..=length {
                assert!(!table.entries.contains_key(&key[..end]));
                assert!(!self.entries.contains_key(&key[..end]));
            }
            let mut combined = self.expand(table, &key[..length]);
            let suffix = table.entries.get_mut(key).unwrap();
            combined.append(suffix);
            *suffix = combined;
        }
    }

    /// A rule L|L also matches after another L|L. Keep only the suffix
    /// at the second edge and let the reader consume one L at a time.
    fn bind_repeats(&self, table: &mut Self) {
        for &point in &table.repeats {
            let pair = [point, point];
            for key in self.entries.keys().chain(table.entries.keys()) {
                if key.len() > 1 && key.contains(&point) {
                    assert_eq!(key, &pair);
                }
            }
            let prefix = self.expand(table, &[point]);
            let combined = table.entries.get_mut(&pair[..]).unwrap();
            let suffix = combined.strip_prefix(prefix.as_slice()).unwrap();
            assert!(!suffix.is_empty());
            *combined = suffix.to_vec();
        }
    }

    fn japanese(&self, xml: &str) -> (Self, Vec<u8>) {
        let mut standard = rules(xml, "\"standard\"")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let eras = standard.next().unwrap();
        assert_eq!(standard.next(), Some("[import ja-u-co-private-kana]"));
        let jis = standard
            .next()
            .unwrap()
            .strip_prefix("&[last regular]<*")
            .unwrap();
        assert!(standard.next().is_none());
        let kana = rules(xml, "\"private-kana\"")
            .trim_start()
            .strip_prefix("[strength 3]")
            .unwrap()
            .trim_start()
            .strip_prefix("[reorder Latn Kana Hani]")
            .unwrap();
        let local = self.tailor(&format!("{eras}\n{kana}"));
        // All JIS entries replace implicit Han primaries. Use a compact
        // ordinal table instead of allocating trie spans for both weights.
        let mut order = BTreeMap::new();
        for (i, c) in jis.chars().enumerate() {
            let point = u32::from(c);
            assert!((0x4e00..=0x9fff).contains(&point));
            assert!(!self.entries.contains_key(&[point][..]));
            assert!(!local.entries.contains_key(&[point][..]));
            let ordinal = 0x8000u16.checked_add(u16::try_from(i).unwrap()).unwrap();
            assert!(
                order
                    .insert(u16::try_from(point).unwrap(), ordinal)
                    .is_none()
            );
        }
        assert_eq!(order.len(), 6355);
        let mut bytes = Vec::new();
        for (point, ordinal) in order {
            bytes.extend(point.to_le_bytes());
            bytes.extend(ordinal.to_le_bytes());
        }
        (local, bytes)
    }

    /// The Hanja in each Korean relation have identical Hangul primary
    /// expansions and differ only at the last syllable's secondary weight.
    fn hanja(&self, xml: &str, elements: &mut Vec<Element>) -> Vec<u8> {
        let mut standard = rules(xml, "\"standard\"")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        assert_eq!(standard.next(), Some("[reorder Hang Hani]"));
        assert!(standard.next().unwrap().starts_with("[optimize ["));
        let mut order = BTreeMap::new();
        let mut syllables = BTreeSet::new();
        for line in standard {
            let (reset, relation) = line.strip_prefix('&').unwrap().split_once("<<").unwrap();
            let mut chars = reset.chars();
            let syllable = chars.next().unwrap();
            assert!(('\u{ac00}'..='\u{d7a3}').contains(&syllable) && chars.next().is_none());
            assert!(syllables.insert(syllable));
            let weights = self.expand(self, &nfd(reset));
            let start = u16::try_from(elements.len()).unwrap();
            let len = u8::try_from(weights.len()).unwrap();
            assert!((2..=3).contains(&len));
            for e in &weights {
                assert_ne!(e.primary, Rank::default());
                assert_eq!(e.secondary, COMMON_SECONDARY);
                assert_eq!(e.tertiary, COMMON_TERTIARY);
            }
            elements.extend(weights);
            assert!(relation.starts_with('*') || relation.chars().count() == 1);
            let list = relation.strip_prefix('*').unwrap_or(relation);
            for (i, c) in list.chars().enumerate() {
                let point = u32::from(c);
                assert!((0x4e00..=0x9fff).contains(&point));
                assert!(!self.entries.contains_key(&[point][..]));
                let rank = u8::try_from(i + 1).unwrap();
                let point = u16::try_from(point).unwrap();
                assert!(order.insert(point, (start, len, rank)).is_none());
            }
        }
        assert_eq!((syllables.len(), order.len()), (477, 7476));
        let mut bytes = Vec::new();
        for (point, (start, len, rank)) in order {
            bytes.extend(point.to_le_bytes());
            bytes.extend(start.to_le_bytes());
            bytes.extend([len, rank]);
        }
        bytes
    }

    fn chinese(&self, data: &Ideographs) -> Self {
        let mut basis = Self {
            entries: self.entries.clone(),
            ..Self::default()
        };
        for (&point, &index) in data.points() {
            basis
                .entries
                .insert(vec![point], vec![Element::ordinal(index)]);
        }
        basis.tailor(data.adjustments())
    }

    /// Unihan changes the root Han order, including the ideographs inside
    /// existing expansions. Preserve their other weights and case flags.
    fn unihan(&self, data: &Ideographs) -> Self {
        let mut replacement = BTreeMap::new();
        for (&point, &index) in data.points() {
            let old = Wide::implicit(point).unwrap().split();
            assert!(HAN.contains(&old.0));
            let new = Wide::ideograph(index).unwrap().split();
            assert!(replacement.insert(old, new).is_none());
        }
        let mut local = Self::default();
        let han = |e: &Element| HAN.contains(&e.primary.0) && e.tertiary.0 != 0;
        for (key, weights) in &self.entries {
            if !weights.iter().any(han) || data.points().contains_key(&key[0]) {
                continue;
            }
            assert_eq!(key.len(), 1);
            // Only NFD input reaches the trie. Decomposable compatibility
            // ideographs get the new primary via their canonical mapping.
            let c = char::from_u32(key[0]).unwrap();
            if nfd(c.encode_utf8(&mut [0; 4])) != *key {
                continue;
            }
            let mut mapped = weights.clone();
            let mut elements = mapped.iter_mut();
            while let Some(lead) = elements.next() {
                if han(lead) {
                    let trail = elements.next().unwrap();
                    assert_eq!((trail.secondary.0, trail.tertiary.0), (0, 0));
                    let old = (lead.primary.0, trail.primary.0);
                    (lead.primary.0, trail.primary.0) = replacement[&old];
                }
            }
            local.entries.insert(key.clone(), mapped);
        }
        for key in self.entries.keys().filter(|key| key.len() > 1) {
            assert!(!local.entries.contains_key(&key[..1]));
        }
        local
    }

    /// Keep long ideograph lists out of the trie. Only explicit root
    /// overrides, contractions, and secondary/tertiary adjustments need edges.
    fn ideographs(&self, data: &Ideographs, mut local: Self, tones: &Self) -> (Self, Vec<u8>) {
        let mut bytes = Vec::new();
        for (&point, &index) in data.points() {
            if self.entries.contains_key(&[point][..]) {
                let weight = vec![Element::ordinal(index)];
                assert!(local.entries.insert(vec![point], weight).is_none());
            } else {
                // Three bytes each for a Unicode scalar and its ordinal.
                for value in [point, index] {
                    let [a, b, c, high] = value.to_le_bytes();
                    assert_eq!(high, 0);
                    bytes.extend([a, b, c]);
                }
            }
        }
        for (key, indices) in data.contexts() {
            let prefix = key[0];
            local.entries.entry(vec![prefix]).or_insert_with(|| {
                if let Some(&index) = data.points().get(&prefix) {
                    return vec![Element::ordinal(index)];
                }
                assert_eq!(prefix, 0xfdd0);
                vec![Element::wide(Wide::implicit(prefix).unwrap())]
            });
            let values = indices.iter().copied().map(Element::ordinal).collect();
            assert!(local.entries.insert(key.clone(), values).is_none());
        }
        for (key, weights) in &mut local.entries {
            assert!(!tones.entries.contains_key(&key[..1]));
            // During tailoring each wide primary is one logical element.
            // Split it only after modifiers have been applied to that element.
            for mut element in std::mem::take(weights) {
                let Rank(lead, trail) = element.primary;
                if lead >= HAN.start && trail != 0 {
                    assert!(trail >= 0x8000);
                    element.primary = Rank(lead, 0);
                    weights.push(element);
                    weights.push(Element {
                        primary: Rank(trail, 0),
                        ..Element::default()
                    });
                } else {
                    weights.push(element);
                }
            }
        }
        (local, bytes)
    }

    fn anchor(&self, tailored: &Self, value: &str) -> Vec<Element> {
        if value == "[last tertiary ignorable]" {
            return vec![Element::default()];
        }
        if value == "[first primary ignorable]" {
            let first = self
                .entries
                .values()
                .flatten()
                .filter(|e| e.primary == Rank(0, 0) && e.secondary != Rank(0, 0))
                .min_by_key(|e| (e.secondary, e.tertiary))
                .unwrap();
            return vec![*first];
        }
        if matches!(
            value,
            "[last primary ignorable]" | "[last secondary ignorable]"
        ) {
            let secondary = value == "[last secondary ignorable]";
            let last = self
                .entries
                .values()
                .flatten()
                .filter(|e| e.primary == Rank(0, 0) && (!secondary || e.secondary == Rank(0, 0)))
                .max_by_key(|e| (e.secondary, e.tertiary))
                .unwrap();
            if secondary && last.tertiary == Rank(0, 0) {
                // UCA has no tertiary-only root elements. WF2 places
                // newly inserted ones above all other tertiary weights.
                let top = self
                    .entries
                    .values()
                    .flatten()
                    .map(|e| e.tertiary.0)
                    .max()
                    .unwrap();
                return vec![Element {
                    tertiary: Rank(top + 1, 0),
                    ..Element::default()
                }];
            }
            return vec![*last];
        }
        if value == "[before 1]\u{fdd1}€" {
            // FractionalUCA defines FDD1 20AC as the currency boundary
            // immediately before U+00A4, the first currency primary.
            let mut weights = self.entries[&[0xa4][..]].clone();
            assert_eq!(weights.len(), 1);
            assert_eq!(weights[0].primary, Rank(0x21af, 0));
            weights[0].primary.0 -= 1;
            return weights;
        }
        if let Some(reset) = value.strip_prefix("[before ") {
            let (level, before) = reset.split_once(']').unwrap();
            let mut weights = self.expand(tailored, &nfd(before.trim_start_matches(pattern_space)));
            assert!(level != "1" || weights.len() == 1);
            let last = weights.last_mut().unwrap();
            let rank = match level {
                "1" => &mut last.primary,
                "2" => &mut last.secondary,
                "3" => &mut last.tertiary,
                _ => panic!("unknown reset level {level}"),
            };
            assert_eq!(rank.1, 0);
            rank.0 = rank.0.checked_sub(1).unwrap();
            return weights;
        }
        self.expand(tailored, &nfd(value))
    }

    fn expand(&self, tailored: &Self, mut key: &[u32]) -> Vec<Element> {
        let mut result = Vec::new();
        while !key.is_empty() {
            let (end, weights) = (1..=key.len())
                .rev()
                .find_map(|end| {
                    let prefix = &key[..end];
                    let weights = tailored
                        .entries
                        .get(prefix)
                        .or_else(|| self.entries.get(prefix))?;
                    Some((end, weights))
                })
                .unwrap();
            result.extend_from_slice(weights);
            key = &key[end..];
        }
        result
    }

    fn assign_case(&self, key: &[u32], weights: &mut [Element]) {
        // UTS #35 derives tailored case from the original primary CEs.
        // When contracting unequal cases, the final CE is mixed-case.
        let root = self.expand(self, key);
        let mut cases = root
            .iter()
            .filter(|e| e.primary != Rank(0, 0))
            .map(|e| e.case);
        let mut last = None;
        for e in weights {
            if e.primary == Rank(0, 0) {
                e.case = Case::Lower;
            } else {
                e.case = cases.next().unwrap_or_default();
                last = Some(e);
            }
        }
        if let Some(last) = last
            && cases.any(|c| c != last.case)
        {
            last.case = Case::Mixed;
        }
    }

    /// `FractionalUCA` gives middle dot a prefix mapping after L or l.
    /// It also matches after a contraction consumes the L. Preserve that
    /// contraction and append only the contextual suffix from allkeys.
    fn inherit_contexts(
        &self,
        entries: &mut BTreeMap<Vec<u32>, Vec<Element>>,
        suppressed: &BTreeSet<u32>,
    ) {
        let mut overlaps = Vec::new();
        for (key, weights) in entries.iter() {
            let &last = key.last().unwrap();
            if key.len() < 2 || !matches!(last, 0x4c | 0x6c) || suppressed.contains(&last) {
                continue;
            }
            for dot in [0xb7, 0x387] {
                if suppressed.contains(&dot) {
                    continue;
                }
                let prefix = &self.entries[&[last][..]];
                let context = &self.entries[&[last, dot][..]];
                let suffix = context.strip_prefix(prefix.as_slice()).unwrap();
                let mut path = key.clone();
                path.push(dot);
                let mut combined = weights.clone();
                combined.extend_from_slice(suffix);
                overlaps.push((path, combined));
            }
        }
        for (path, weights) in overlaps {
            assert!(entries.insert(path, weights).is_none());
        }
    }

    fn insert(
        self,
        root: Tailoring,
        edges: &mut BTreeMap<(u16, u32), Node>,
        elements: &mut Vec<Element>,
        digits: &BTreeMap<u32, u8>,
    ) {
        // Each span start identifies a node, leaving the root sentinels free.
        let mut paths = BTreeMap::new();
        for (path, weights) in self.entries {
            let (&point, prefix) = path.split_last().unwrap();
            let mut digit = u8::MAX;
            let parent = if prefix.is_empty() {
                if let Some(&n) = digits.get(&point) {
                    digit = n;
                }
                root.root()
            } else {
                let previous = edges.get_mut(paths.get(prefix).unwrap()).unwrap();
                assert!(previous.digit == u8::MAX || root == Tailoring::EMOJI);
                if previous.repeats {
                    assert_eq!(prefix, [point]);
                } else {
                    previous.extends = true;
                }
                previous.id
            };
            let id = u16::try_from(elements.len()).unwrap();
            elements.extend(weights);
            let end = u16::try_from(elements.len()).unwrap();
            if id == end {
                assert!(!prefix.is_empty());
                assert!(matches!(
                    root,
                    Tailoring::ROOT | Tailoring::EMOJI | Tailoring::JAPANESE
                ));
                // Keep the empty span's id unique for outgoing edges.
                elements.push(Element::default());
            }
            let node = Node {
                id,
                end,
                digit,
                extends: false,
                repeats: prefix.is_empty() && self.repeats.contains(&point),
            };
            let edge = (parent, point);
            paths.insert(path, edge);
            assert!(edges.insert(edge, node).is_none());
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Element {
    primary: Rank,
    secondary: Rank,
    tertiary: Rank,
    variable: bool,
    ducet_variable: bool,
    case: Case,
}

impl Element {
    fn ordinal(index: u32) -> Self {
        Self::wide(Wide::ideograph(index).unwrap())
    }

    fn wide(weight: Wide) -> Self {
        let (lead, trail) = weight.split();
        Self {
            primary: Rank(lead, trail),
            secondary: COMMON_SECONDARY,
            tertiary: COMMON_TERTIARY,
            ..Self::default()
        }
    }

    fn advance(&mut self, op: &str, table: &mut Table) {
        // A reset may insert inside an earlier chain. Move subsequent
        // ranks at the same strength, including their uses in expansions.
        for e in table.entries.values_mut().flatten() {
            let (after, rank) = match op {
                "<" => (self.primary, &mut e.primary),
                "<<" if e.primary == self.primary => (self.secondary, &mut e.secondary),
                "<<<" if (e.primary, e.secondary) == (self.primary, self.secondary) => {
                    (self.tertiary, &mut e.tertiary)
                }
                _ => continue,
            };
            if rank.0 == after.0 && rank.1 > after.1 {
                rank.1 += 1;
            }
        }
        match op {
            "<" => {
                self.primary.1 += 1;
                self.secondary = COMMON_SECONDARY;
                self.tertiary = COMMON_TERTIARY;
            }
            "<<" => {
                self.secondary.1 += 1;
                self.tertiary = COMMON_TERTIARY;
            }
            "<<<" => self.tertiary.1 += 1,
            // ECMA-402 compares at most through tertiary strength.
            "=" | "<<<<" => {}
            _ => panic!("unknown relation {op}"),
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Case {
    #[default]
    Lower,
    Mixed,
    Upper,
}

/// A root weight and its position among inserted weights before the next.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct Rank(u16, u16);

struct Node {
    id: u16,
    end: u16,
    digit: u8,
    extends: bool,
    repeats: bool,
}

fn combining_class(value: u32) -> u8 {
    let scalar = char::from_u32(value).expect("invalid collation scalar");
    jillclimb_normalize::combining_class(scalar.into())
}

fn main() {
    let mut args = env::args_os().skip(1);
    let allkeys = fs::read_to_string(args.next().unwrap()).unwrap();
    let ducet = fs::read_to_string(args.next().unwrap()).unwrap();
    let fractional = fs::read_to_string(args.next().unwrap()).unwrap();
    let unicode = fs::read_to_string(args.next().unwrap()).unwrap();
    let directory = PathBuf::from(args.next().unwrap());
    let mut xml = BTreeMap::new();
    for path in args.map(PathBuf::from) {
        let language = path.file_stem().unwrap().to_str().unwrap();
        let data = fs::read_to_string(&path).unwrap();
        assert!(xml.insert(language.to_owned(), data).is_none());
    }
    let mut table = Table::parse(&allkeys);
    let search_rules = rules(&xml["root"], "\"search\"");
    let search = table.tailor(search_rules);
    let emoji = table.tailor(rules(&xml["root"], "'emoji'"));
    let eor = table.tailor(rules(&xml["root"], "\"eor\""));
    let phonebook = table.tailor(rules(&xml["de"], "\"phonebook\""));
    let spanish_rules = rules(&xml["es"], "\"standard\"");
    let spanish = table.tailor(spanish_rules);
    let traditional_es = table.tailor(rules(&xml["es"], "\"traditional\""));
    let swedish = table.tailor(rules(&xml["sv"], "\"standard\""));
    let traditional_sv = table.tailor(rules(&xml["sv"], "\"traditional\""));
    let turkish = table.tailor(rules(&xml["tr"], "\"standard\""));
    let upper_first = |language: &str| {
        let local = rules(&xml[language], "\"standard\"")
            .trim_start()
            .strip_prefix("[caseFirst upper]")
            .unwrap();
        table.tailor(local)
    };
    let danish = upper_first("da");
    let maltese = upper_first("mt");
    let finnish = table.tailor(rules(&xml["fi"], "\"standard\""));
    let traditional_fi = table.tailor(rules(&xml["fi"], "\"traditional\""));
    let norwegian = table.tailor(rules(&xml["no"], "\"standard\""));
    let (japanese, jis) = table.japanese(&xml["ja"]);
    fs::write(directory.join("jis.bin"), jis).unwrap();
    let lingala = table.tailor(rules(&xml["ln"], "\"standard\""));
    let phonetic = table.tailor(rules(&xml["ln"], "\"phonetic\""));
    let sinhala = |kind| {
        let local = rules(&xml["si"], kind)
            .trim_start()
            .strip_prefix("[normalization on]")
            .unwrap()
            .trim_start()
            .strip_prefix("[reorder Sinh Deva Beng Guru Gujr Orya Taml Telu Knda Mlym]")
            .unwrap();
        table.tailor(local)
    };
    let dictionary = sinhala("\"dictionary\"");
    let sinhala = sinhala("\"standard\"");
    let arabic = |kind| {
        let local = rules(&xml["ar"], kind)
            .trim_start()
            .strip_prefix("[reorder Arab]")
            .unwrap();
        table.tailor(local)
    };
    let compat = arabic("\"compat\"");
    let arabic = arabic("\"standard\"");
    // First primaries after FractionalUCA script boundaries. Deva through
    // Mlym form one contiguous group in the requested Sinhala order.
    let groups = [
        ("latin", 0x61, 0x23ec),
        ("greek", 0x391, 0x278d),
        ("arabic", 0x621, 0x2ad5),
        ("syriac", 0x710, 0x2bc6),
        ("devanagari", 0x950, 0x2e71),
        ("sinhala", 0xd85, 0x30ea),
        ("meetei", 0xabc0, 0x3138),
        ("thai", 0xe01, 0x373b),
        ("lao", 0xede, 0x377b),
        ("hangul", 0x1100, 0x4771),
        ("kana", 0x3041, 0x48d6),
        ("bopomofo", 0x3105, 0x4a28),
        ("yi", 0xa000, 0x4a60),
    ];
    for (_, cp, primary) in groups {
        assert_eq!(table.entries[&[cp][..]][0].primary, Rank(primary, 0));
    }
    // These imports have disjoint first-point trees. Search can consult
    // them in precedence order without copying either one.
    for (language, delta, local) in [
        ("da", "[import da-u-co-standard]\n[caseFirst off]", &danish),
        ("de", "[import de-u-co-phonebk]", &phonebook),
        ("es", spanish_rules.trim(), &spanish),
        ("fi", "[import fi-u-co-standard]", &finnish),
        ("no", "[import no-u-co-standard]", &norwegian),
        ("sv", "[import sv-u-co-standard]", &swedish),
        ("tr", "[import tr-u-co-standard]", &turkish),
    ] {
        let mut imports = rules(&xml[language], "\"search\"")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        assert_eq!(imports.next(), Some("[import und-u-co-search]"));
        assert!(imports.eq(delta.lines()));
        for key in local.entries.keys() {
            assert!(!search.entries.contains_key(&key[..1]));
        }
    }
    // Bokmål and Nynorsk inherit no. French and Italian inherit the root.
    for language in ["fr", "it", "nb", "nn"] {
        assert!(!xml[language].contains("<collations"));
    }
    let (options, thai) = rules(&xml["th"], "\"standard\"")
        .split_once("[reorder Thai]")
        .unwrap();
    assert!(
        options
            .trim()
            .lines()
            .map(str::trim)
            .eq(["[normalization on]", "[alternate shifted]"])
    );
    let thai = table.tailor(thai);

    let mut digits = BTreeMap::new();
    for line in unicode.lines() {
        let mut fields = line.split(';');
        let point = hex(fields.next().unwrap());
        let value = fields.nth(5).unwrap();
        if !value.is_empty() {
            let digit = value.parse::<u8>().unwrap();
            assert!(digit <= 9 && digits.insert(point, digit).is_none());
            let weights = &table.entries[[point].as_slice()];
            assert_eq!(weights.len(), 1);
            assert_eq!(weights[0].primary, Rank(0x21e6 + u16::from(digit), 0));
            assert!(!weights[0].variable);
        }
    }

    let mut edges = BTreeMap::new();
    let mut elements = Vec::new();
    let hanja = table.hanja(&xml["ko"], &mut elements);
    fs::write(directory.join("hanja.bin"), hanja).unwrap();
    // Some archaic Jamo reset to a modern Jamo changed by root search.
    // Resolve the import first, then share every inherited subtree.
    let local = rules(&xml["ko"], "\"search\"")
        .trim_start()
        .strip_prefix("[import und-u-co-search]")
        .unwrap();
    let mut korean_search = table.tailor(&format!("{search_rules}\n{local}"));
    let jamo = table.tailor(rules(&xml["ko"], "\"searchjl\""));
    assert_eq!(jamo.repeats.len(), 5);
    for (key, weights) in &search.entries {
        assert!(korean_search.entries.remove(key).as_ref() == Some(weights));
    }
    for key in korean_search.entries.keys() {
        assert!(!search.entries.contains_key(&key[..1]));
    }
    // These wide leads are reserved for tailored Han.
    for e in table.entries.values().flatten() {
        assert!(!(HAN.start..=JIS_LEAD).contains(&e.primary.0) || e.tertiary.0 == 0);
    }
    assert!(xml["zh"].contains("<defaultCollation>pinyin</defaultCollation>"));
    assert!(xml["zh_Hant"].contains("<defaultCollation>stroke</defaultCollation>"));
    let tones = table.tailor(rules(&xml["zh"], "'private-pinyin'"));
    for (language, kind, imports) in [
        ("ja", "\"unihan\"", "[import ja-u-co-private-kana]"),
        ("ko", "'unihan'", "[reorder Hang Hani]"),
        (
            "zh",
            "'unihan'",
            "[import zh-u-co-private-pinyin]\n[reorder Hani Bopo]",
        ),
    ] {
        let local = rules(&xml[language], kind)
            .trim()
            .strip_prefix("[import und-u-co-private-unihan]")
            .unwrap();
        assert!(local.trim().lines().map(str::trim).eq(imports.lines()));
    }
    let write_order = |kind, data: &Ideographs, local| {
        let (local, ordinals) = table.ideographs(data, local, &tones);
        fs::write(directory.join(format!("{kind}.bin")), ordinals).unwrap();
        local
    };
    let chinese = |kind| {
        let data = Ideographs::chinese(&xml["zh"], kind);
        write_order(kind, &data, table.chinese(&data))
    };
    let pinyin = chinese("pinyin");
    let stroke = chinese("stroke");
    let zhuyin = chinese("zhuyin");
    let data = Ideographs::unihan(&fractional, &xml["root"]);
    let unihan = write_order("unihan", &data, table.unihan(&data));
    // Japanese Unihan imports the kana rules but omits the era-symbol
    // reorder. Its root expansions must take precedence over all five.
    for key in japanese.entries.keys() {
        assert_eq!(
            unihan.entries.contains_key(&key[..1]),
            matches!(key[0], 0x32ff | 0x337b..=0x337e)
        );
    }
    let cldr = table.share_ducet(Table::parse(&ducet));
    let tables = [
        (Tailoring::ROOT, table),
        (Tailoring::CLDR, cldr),
        (Tailoring::SEARCH, search),
        (Tailoring::EMOJI, emoji),
        (Tailoring::EOR, eor),
        (Tailoring::PHONEBOOK, phonebook),
        (Tailoring::THAI, thai),
        (Tailoring::SPANISH, spanish),
        (Tailoring::TRADITIONAL_SPANISH, traditional_es),
        (Tailoring::SWEDISH, swedish),
        (Tailoring::TRADITIONAL_SWEDISH, traditional_sv),
        (Tailoring::TURKISH, turkish),
        (Tailoring::JAPANESE, japanese),
        (Tailoring::LINGALA, lingala),
        (Tailoring::PHONETIC, phonetic),
        (Tailoring::SINHALA, sinhala),
        (Tailoring::DICTIONARY, dictionary),
        (Tailoring::ARABIC, arabic),
        (Tailoring::COMPAT, compat),
        (Tailoring::KOREAN_SEARCH, korean_search),
        (Tailoring::CHINESE_TONES, tones),
        (Tailoring::PINYIN, pinyin),
        (Tailoring::STROKE, stroke),
        (Tailoring::ZHUYIN, zhuyin),
        (Tailoring::UNIHAN, unihan),
        (Tailoring::JAMO, jamo),
        (Tailoring::DANISH, danish),
        (Tailoring::MALTESE, maltese),
        (Tailoring::FINNISH, finnish),
        (Tailoring::TRADITIONAL_FINNISH, traditional_fi),
        (Tailoring::NORWEGIAN, norwegian),
    ];
    let mut roots = BTreeSet::new();
    for (root, table) in tables {
        assert!(roots.insert(root.root()));
        table.insert(root, &mut edges, &mut elements, &digits);
    }
    assert!(elements.len() <= usize::from(*roots.first().unwrap()));
    let mut nodes = Vec::new();
    for ((parent, point), node) in edges {
        nodes.extend(parent.to_le_bytes());
        nodes.extend(point.to_le_bytes());
        nodes.extend(node.id.to_le_bytes());
        nodes.extend(node.end.to_le_bytes());
        let kind = if node.repeats {
            2
        } else {
            u8::from(node.extends)
        };
        nodes.extend([node.digit, kind]);
    }
    fs::write(directory.join("nodes.bin"), nodes).unwrap();

    let primaries = ranks(&elements, |e| e.primary);
    let secondaries = ranks(&elements, |e| e.secondary);
    let tertiaries = ranks(&elements, |e| e.tertiary);
    // Implicit weights and numeric runs are synthesized by the interpreter.
    let numeric = primaries[&Rank(0x21e6, 0)].checked_sub(1).unwrap();
    let secondary = secondaries[&COMMON_SECONDARY];
    let tertiary = u8::try_from(tertiaries[&COMMON_TERTIARY]).unwrap();
    let mut anchors =
        format!("Anchors {{ numeric: {numeric}, secondary: {secondary}, tertiary: {tertiary},");
    for (name, _, primary) in groups {
        write!(anchors, "{name}: {},", primaries[&Rank(primary, 0)]).unwrap();
    }
    anchors.push('}');
    fs::write(directory.join("anchors.in"), anchors).unwrap();
    let mut data = Vec::new();
    for element in elements {
        // The JIS prefix immediately preceding implicit Han is unused.
        assert!(element.primary.0 != JIS_LEAD || element.tertiary.0 == 0);
        data.extend(primaries[&element.primary].to_le_bytes());
        data.extend(secondaries[&element.secondary].to_le_bytes());
        data.push(u8::try_from(tertiaries[&element.tertiary]).unwrap());
        let case = match element.case {
            Case::Lower => 0,
            Case::Upper => 2,
            Case::Mixed => 4,
        };
        data.push(u8::from(element.variable) | case | (u8::from(element.ducet_variable) << 3));
    }
    fs::write(directory.join("elements.bin"), data).unwrap();
}

fn ranks(elements: &[Element], pick: impl Fn(&Element) -> Rank) -> BTreeMap<Rank, u16> {
    let mut ranks = BTreeMap::new();
    for element in elements {
        ranks.insert(pick(element), 0);
    }
    let mut next = 0u32;
    for (&Rank(base, _), value) in &mut ranks {
        let rank = next.max(u32::from(base));
        // No weight can move into or within the implicit-primary range.
        assert!(rank < 0x8000 || rank == u32::from(base));
        *value = u16::try_from(rank).unwrap();
        next = rank + 1;
    }
    assert_eq!(ranks[&Rank(0, 0)], 0);
    ranks
}

fn suppress(points: &mut BTreeSet<u32>, set: &str) {
    let mut chars = set.chars().filter(|c| !c.is_whitespace()).peekable();
    let mut start = None;
    while let Some(c) = chars.next() {
        let point = if c == '\\' {
            assert_eq!(chars.next(), Some('u'));
            hex(&chars.by_ref().take(4).collect::<String>())
        } else {
            u32::from(c)
        };
        if chars.next_if_eq(&'-').is_some() {
            assert!(start.replace(point).is_none());
        } else {
            points.extend(start.take().unwrap_or(point)..=point);
        }
    }
    assert!(start.is_none());
}

fn nfd(text: &str) -> Vec<u32> {
    let input: Vec<u16> = text.encode_utf16().collect();
    let len = Form::Nfd.length::<()>(&input, || Ok(())).unwrap();
    let mut units = vec![0; len];
    assert_eq!(
        Form::Nfd
            .write::<()>(&input, &mut units, || Ok(()))
            .unwrap(),
        len
    );
    char::decode_utf16(units)
        .map(|c| u32::from(c.unwrap()))
        .collect()
}
