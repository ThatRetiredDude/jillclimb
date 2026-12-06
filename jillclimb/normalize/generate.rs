//! Derive UAX #15 tables from the pinned Unicode Character Database.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::PathBuf;

type Mappings = BTreeMap<char, String>;

fn main() {
    let mut args = env::args_os().skip(1);
    let data = fs::read_to_string(args.next().unwrap()).unwrap();
    let properties = fs::read_to_string(args.next().unwrap()).unwrap();
    let directory = PathBuf::from(args.next().unwrap());
    let exclusions = exclusions(&properties);

    let mut classes = Vec::new();
    let mut canonical = Mappings::new();
    let mut compatibility = Mappings::new();
    let mut pairs = BTreeMap::new();
    let mut previous = None;
    for line in data.lines() {
        let mut fields = line.split(';');
        let value = hex(fields.next().unwrap());
        assert!(previous.is_none_or(|last| last < value));
        previous = Some(value);
        let name = fields.next().unwrap();
        let class = fields.nth(1).unwrap().parse::<u8>().unwrap();
        let mapping = fields.nth(1).unwrap();
        if class == 0 && mapping.is_empty() {
            continue;
        }
        assert!(!name.ends_with(", First>") && !name.ends_with(", Last>"));
        let point = char::from_u32(value).unwrap();
        if class != 0 {
            classes.extend(value.to_le_bytes());
            classes.push(class);
        }
        if mapping.is_empty() {
            continue;
        }
        let mut parts = mapping.split_whitespace();
        let tagged = mapping.starts_with('<');
        if tagged {
            parts.next();
        }
        let sequence: String = parts
            .map(|part| char::from_u32(hex(part)).unwrap())
            .collect();
        assert!(!sequence.is_empty());
        if !tagged {
            if !exclusions.contains(&value) {
                let mut scalars = sequence.chars();
                let first = scalars.next().unwrap();
                let second = scalars.next().unwrap();
                assert!(scalars.next().is_none());
                // In-place composition replaces only the starter's UTF-16 units.
                assert_eq!(first.len_utf16(), point.len_utf16());
                assert!(pairs.insert((first, second), point).is_none());
            }
            canonical.insert(point, sequence.clone());
        }
        compatibility.insert(point, sequence);
    }
    let mut compositions = Vec::new();
    for ((first, second), result) in pairs {
        for point in [first, second, result] {
            compositions.extend(u32::from(point).to_le_bytes());
        }
    }

    let canonical = expand(&canonical);
    let compatibility = expand(&compatibility);
    let mut sequences = String::new();
    let mut decompositions = Vec::new();
    for (point, sequence) in compatibility {
        decompositions.extend(u32::from(point).to_le_bytes());
        // Empty canonical span means the input is its own canonical decomposition.
        let standard = canonical.get(&point).map_or("", String::as_str);
        for text in [standard, &sequence] {
            let start = u16::try_from(sequences.len()).unwrap();
            sequences.push_str(text);
            let end = u16::try_from(sequences.len()).unwrap();
            decompositions.extend(start.to_le_bytes());
            decompositions.extend(end.to_le_bytes());
        }
    }

    fs::write(directory.join("classes.bin"), classes).unwrap();
    fs::write(directory.join("compositions.bin"), compositions).unwrap();
    fs::write(directory.join("decompositions.bin"), decompositions).unwrap();
    fs::write(directory.join("sequences.txt"), sequences).unwrap();
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap()
}

fn exclusions(properties: &str) -> BTreeSet<u32> {
    let mut excluded = BTreeSet::new();
    for line in properties.lines() {
        let data = line.split('#').next().unwrap();
        let Some((range, property)) = data.split_once(';') else {
            continue;
        };
        if property.trim() == "Full_Composition_Exclusion" {
            let range = range.trim();
            let (start, end) = range.split_once("..").unwrap_or((range, range));
            excluded.extend(hex(start)..=hex(end));
        }
    }
    excluded
}

// Resolve transitive mappings here so guest input never needs a decomposition stack.
fn expand(mappings: &Mappings) -> Mappings {
    let mut resolved = Mappings::new();
    while resolved.len() < mappings.len() {
        let before = resolved.len();
        'pending: for (&source, mapping) in mappings {
            if resolved.contains_key(&source) {
                continue;
            }
            let mut sequence = String::new();
            for point in mapping.chars() {
                if let Some(expansion) = resolved.get(&point) {
                    sequence.push_str(expansion);
                } else if mappings.contains_key(&point) {
                    continue 'pending;
                } else {
                    // Hangul syllables decompose algorithmically. None occur in these mappings.
                    assert!(!('\u{ac00}'..'\u{d7a4}').contains(&point));
                    sequence.push(point);
                }
            }
            resolved.insert(source, sequence);
        }
        assert!(resolved.len() > before, "cyclic decomposition");
    }
    resolved
}
