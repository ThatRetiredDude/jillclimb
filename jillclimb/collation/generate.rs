//! Compile the CLDR root collation element table into a prefix trie.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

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
    let directory = PathBuf::from(args.next().unwrap());
    assert!(allkeys.lines().any(|line| line == "@version 18.0.0"));

    let mut digits = BTreeMap::new();
    for line in unicode.lines() {
        let mut fields = line.split(';');
        let point = hex(fields.next().unwrap());
        let value = fields.nth(5).unwrap();
        if !value.is_empty() {
            let digit = value.parse::<u8>().unwrap();
            assert!(digit <= 9 && digits.insert(point, digit).is_none());
        }
    }

    let mut entries = BTreeMap::new();
    let mut elements = Vec::new();
    let mut count = 0u16;
    for line in allkeys.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() || line == "@version 18.0.0" {
            continue;
        }
        let (points, text) = line.split_once(';').unwrap();
        let key: Vec<_> = points.split_ascii_whitespace().map(hex).collect();
        let digit = match key[..] {
            [point] => digits.remove(&point),
            _ => None,
        };
        let id = count;
        for text in text.trim().split_terminator(']') {
            let (variable, fields) = if let Some(suffix) = text.strip_prefix("[*") {
                (true, suffix)
            } else {
                (false, text.strip_prefix("[.").unwrap())
            };
            let mut fields = fields.split('.').map(hex);
            let primary = u16::try_from(fields.next().unwrap()).unwrap();
            let secondary = u16::try_from(fields.next().unwrap()).unwrap();
            let tertiary = u8::try_from(fields.next().unwrap()).unwrap();
            assert!(fields.next().is_none());
            if let Some(digit) = digit {
                // Numeric runs sort just before the primaries of decimal digits.
                assert_eq!(primary, 0x2278 + u16::from(digit));
                assert!(count == id && !variable);
            }
            elements.extend(primary.to_le_bytes());
            elements.extend(secondary.to_le_bytes());
            elements.extend([tertiary, u8::from(variable)]);
            count = count.checked_add(1).unwrap();
        }
        assert!(count > id);
        let node = Node {
            id,
            end: count,
            digit: digit.unwrap_or(u8::MAX),
            extends: false,
        };
        assert!(entries.insert(key, node).is_none());
    }
    assert!(digits.is_empty());

    // Every proper prefix of a contraction must have weights of its own.
    // This allows greedy matching and makes the start of a weight span a
    // unique node identifier. The root sentinel cannot identify a span.
    let mut edges = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for (path, node) in entries {
        let (&point, prefix) = path.split_last().unwrap();
        let parent = if prefix.is_empty() {
            u16::MAX
        } else {
            let previous: &mut Node = edges.get_mut(paths.get(prefix).unwrap()).unwrap();
            assert_eq!(previous.digit, u8::MAX);
            previous.extends = true;
            previous.id
        };
        let edge = (parent, point);
        paths.insert(path, edge);
        assert!(edges.insert(edge, node).is_none());
    }
    let mut nodes = Vec::new();
    for ((parent, point), node) in edges {
        nodes.extend(parent.to_le_bytes());
        nodes.extend(point.to_le_bytes());
        nodes.extend(node.id.to_le_bytes());
        nodes.extend(node.end.to_le_bytes());
        nodes.extend([node.digit, u8::from(node.extends)]);
    }
    fs::write(directory.join("nodes.bin"), nodes).unwrap();
    fs::write(directory.join("elements.bin"), elements).unwrap();
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap()
}
