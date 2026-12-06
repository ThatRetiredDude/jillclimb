//! Compile the CLDR root order and search tailoring into sparse prefix tries.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::PathBuf;

use normalize::Form;

const ROOT: u16 = u16::MAX;
const SEARCH: u16 = ROOT - 1;
const COMMON_SECONDARY: Rank = Rank(0x20, 0);
const COMMON_TERTIARY: Rank = Rank(2, 0);

struct Table {
    entries: BTreeMap<Vec<u32>, Vec<Element>>,
}

impl Table {
    fn parse(allkeys: &str) -> Self {
        assert!(allkeys.lines().any(|line| line == "@version 18.0.0"));
        let mut entries = BTreeMap::new();
        for line in allkeys.lines() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() || line == "@version 18.0.0" {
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
                    // UTS #35 "Case Parameters" for untailored mappings.
                    upper: matches!(tertiary, 0x08..=0x0c | 0x0e | 0x11 | 0x12 | 0x1d),
                });
            }
            assert!(!weights.is_empty() && entries.insert(key, weights).is_none());
        }
        Self { entries }
    }

    fn search(&self, xml: &str) -> Self {
        let (_, xml) = xml.split_once("<collation type=\"search\">").unwrap();
        let (_, xml) = xml.split_once("<cr><![CDATA[").unwrap();
        let (rules, _) = xml.split_once("]]></cr>").unwrap();
        let mut entries = BTreeMap::new();
        let mut suppressed = BTreeSet::new();
        let mut weights = Vec::new();
        for line in rules.lines() {
            let mut text = line.split('#').next().unwrap().trim();
            if text == "[normalization on]" {
                continue;
            }
            if let Some(set) = text.strip_prefix("[suppressContractions [") {
                suppress(&mut suppressed, set.strip_suffix("]]").unwrap());
                continue;
            }
            while !text.is_empty() {
                let op = ["&", "<<<", "<<", "<", "="]
                    .into_iter()
                    .find(|op| text.starts_with(op))
                    .unwrap();
                let rest = text.strip_prefix(op).unwrap().trim_start();
                let (value, rest) = if let Some(quoted) = rest.strip_prefix('\'') {
                    quoted.split_once('\'').unwrap()
                } else {
                    rest.split_at(rest.find(['<', '=']).unwrap_or(rest.len()))
                };
                text = rest.trim_start();
                let value = value.trim_end();
                assert!(!value.is_empty());
                if op == "&" {
                    weights = self.anchor(value);
                    continue;
                }
                weights.last_mut().unwrap().advance(op);
                assert!(entries.insert(nfd(value), weights.clone()).is_none());
            }
        }

        // Copy only affected first-point subtrees. This preserves untailored
        // contractions while admitting new ones on the same starting point.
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
        Self { entries }
    }

    fn anchor(&self, value: &str) -> Vec<Element> {
        if value == "[last primary ignorable]" {
            let last = self
                .entries
                .values()
                .flatten()
                .filter(|e| e.primary == Rank(0, 0))
                .max_by_key(|e| (e.secondary, e.tertiary))
                .unwrap();
            return vec![*last];
        }
        let key = nfd(value);
        if let Some(weights) = self.entries.get(&key) {
            return weights.clone();
        }
        // Multi-point Korean resets are expansions of individual jamos.
        let mut result = Vec::new();
        for cp in key {
            result.extend_from_slice(self.entries.get([cp].as_slice()).unwrap());
        }
        result
    }

    fn insert(
        self,
        root: u16,
        edges: &mut BTreeMap<(u16, u32), Node>,
        elements: &mut Vec<Element>,
        digits: &BTreeMap<u32, u8>,
    ) {
        // Every proper prefix of a contraction has weights of its own.
        // Each span start identifies a node, leaving the root sentinels free.
        let mut paths = BTreeMap::new();
        for (path, weights) in self.entries {
            let (&point, prefix) = path.split_last().unwrap();
            let mut digit = u8::MAX;
            let parent = if prefix.is_empty() {
                if let Some(&n) = digits.get(&point) {
                    digit = n;
                }
                root
            } else {
                let previous = edges.get_mut(paths.get(prefix).unwrap()).unwrap();
                assert_eq!(previous.digit, u8::MAX);
                previous.extends = true;
                previous.id
            };
            let id = u16::try_from(elements.len()).unwrap();
            elements.extend(weights);
            let end = u16::try_from(elements.len()).unwrap();
            assert!(end > id && end <= SEARCH);
            let node = Node {
                id,
                end,
                digit,
                extends: false,
            };
            let edge = (parent, point);
            paths.insert(path, edge);
            assert!(edges.insert(edge, node).is_none());
        }
    }
}

#[derive(Clone, Copy)]
struct Element {
    primary: Rank,
    secondary: Rank,
    tertiary: Rank,
    variable: bool,
    upper: bool,
}

impl Element {
    fn advance(&mut self, op: &str) {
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
            "=" => {}
            _ => panic!("unknown relation {op}"),
        }
    }
}

/// A root weight and its position among inserted weights before the next.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Rank(u16, u16);

struct Node {
    id: u16,
    end: u16,
    digit: u8,
    extends: bool,
}

fn main() {
    let mut args = env::args_os().skip(1);
    let allkeys = fs::read_to_string(args.next().unwrap()).unwrap();
    let unicode = fs::read_to_string(args.next().unwrap()).unwrap();
    let xml = fs::read_to_string(args.next().unwrap()).unwrap();
    let directory = PathBuf::from(args.next().unwrap());
    let table = Table::parse(&allkeys);
    let search = table.search(&xml);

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
            assert_eq!(weights[0].primary, Rank(0x2278 + u16::from(digit), 0));
            assert!(!weights[0].variable);
        }
    }

    let mut edges = BTreeMap::new();
    let mut elements = Vec::new();
    table.insert(ROOT, &mut edges, &mut elements, &digits);
    search.insert(SEARCH, &mut edges, &mut elements, &digits);
    let mut nodes = Vec::new();
    for ((parent, point), node) in edges {
        nodes.extend(parent.to_le_bytes());
        nodes.extend(point.to_le_bytes());
        nodes.extend(node.id.to_le_bytes());
        nodes.extend(node.end.to_le_bytes());
        nodes.extend([node.digit, u8::from(node.extends)]);
    }
    fs::write(directory.join("nodes.bin"), nodes).unwrap();

    let primaries = ranks(&elements, |e| e.primary);
    let secondaries = ranks(&elements, |e| e.secondary);
    let tertiaries = ranks(&elements, |e| e.tertiary);
    // Implicit weights and numeric runs are synthesized by the interpreter.
    assert_eq!(secondaries[&COMMON_SECONDARY], 0x20);
    assert_eq!(tertiaries[&COMMON_TERTIARY], 2);
    let numeric = primaries[&Rank(0x2278, 0)].checked_sub(1).unwrap();
    let mut data = Vec::new();
    for element in elements {
        data.extend(primaries[&element.primary].to_le_bytes());
        data.extend(secondaries[&element.secondary].to_le_bytes());
        data.push(u8::try_from(tertiaries[&element.tertiary]).unwrap());
        data.push(u8::from(element.variable) | (u8::from(element.upper) << 1));
    }
    fs::write(directory.join("numeric.bin"), numeric.to_le_bytes()).unwrap();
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

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap()
}
