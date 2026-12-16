//! Build case conversion and folding tables from the normative Unicode data.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env::args_os;
use std::fs::read_to_string;

fn main() {
    let mut args = args_os().skip(1);
    let mut read = || {
        read_to_string(args.next().expect("missing UCD file path")).expect("cannot read UCD file")
    };
    let unicode = read();
    let special = read();
    let folding = read();
    let core = read();
    let props = read();

    let mut lower = BTreeMap::new();
    let mut upper = BTreeMap::new();
    let mut above = Vec::new();
    let mut intervening = Vec::new();
    for row in rows(&unicode) {
        let point = hex(row[0]);
        if !row[12].is_empty() {
            upper.insert(point, units(row[12]));
        }
        if !row[13].is_empty() {
            lower.insert(point, units(row[13]));
        }
        match row[3] {
            "0" => (),
            "230" => above.push((point, point)),
            _ => intervening.push((point, point)),
        }
    }
    for row in rows(&special) {
        // Conditional rules operate on the original string in CaseMapping.
        if row[4].is_empty() {
            let point = hex(row[0]);
            lower.insert(point, units(row[1]));
            upper.insert(point, units(row[3]));
        }
    }

    // ECMA-262 Canonicalize without a Unicode flag takes one code unit,
    // rejects expansions, and never folds a non-ASCII unit into ASCII.
    let mut legacy = BTreeMap::new();
    for (&point, value) in &upper {
        if let [unit] = value.as_slice()
            && point <= 0xffff
            && (point < 0x80 || *unit >= 0x80)
            && point != u32::from(*unit)
        {
            legacy.insert(point, u32::from(*unit));
        }
    }
    let mut simple = BTreeMap::new();
    for row in rows(&folding) {
        if matches!(row[1], "C" | "S") {
            assert!(simple.insert(hex(row[0]), hex(row[2])).is_none());
        }
    }

    conversions("LOWER", lower);
    conversions("UPPER", upper);
    folds("LEGACY", legacy);
    folds("UNICODE", simple);
    ranges("ABOVE", above);
    ranges("INTERVENING", intervening);
    ranges("CASED", property(&core, "Cased"));
    ranges("IGNORABLE", property(&core, "Case_Ignorable"));
    ranges("SOFT_DOTTED", property(&props, "Soft_Dotted"));
}

fn rows(data: &str) -> impl Iterator<Item = Vec<&str>> {
    data.lines().filter_map(|line| {
        let line = line
            .split_once('#')
            .map_or(line, |(fields, _)| fields)
            .trim();
        if line.is_empty() {
            None
        } else {
            Some(line.split(';').map(str::trim).collect())
        }
    })
}

fn hex(code: &str) -> u32 {
    u32::from_str_radix(code, 16).expect("invalid hexadecimal code point in UCD file")
}

fn units(mapping: &str) -> Vec<u16> {
    let mut units = Vec::new();
    for code in mapping.split_whitespace() {
        let point = char::from_u32(hex(code)).expect("invalid Unicode scalar in case mapping");
        units.extend_from_slice(point.encode_utf16(&mut [0; 2]));
    }
    assert!(units.len() <= 3);
    units
}

fn property(data: &str, name: &str) -> Vec<(u32, u32)> {
    let mut result = Vec::new();
    for row in rows(data) {
        if row[1] == name {
            let (first, last) = row[0].split_once("..").unwrap_or((row[0], row[0]));
            result.push((hex(first), hex(last)));
        }
    }
    result
}

fn literal(point: u32) -> String {
    if point <= 0xffff {
        format!("0x{point:04x}")
    } else {
        format!("0x{:x}_{:04x}", point >> 16, point & 0xffff)
    }
}

fn conversions(name: &str, mappings: BTreeMap<u32, Vec<u16>>) {
    println!("\nstatic {name}: &[(u32, &[u16])] = &[");
    for (point, value) in mappings {
        if value.as_slice() != char::from_u32(point).unwrap().encode_utf16(&mut [0; 2]) {
            println!("    ({}, &{value:?}),", literal(point));
        }
    }
    println!("];");
}

fn folds(name: &str, mappings: BTreeMap<u32, u32>) {
    let mut inverse = Vec::new();
    for (&source, &target) in &mappings {
        assert!(
            !mappings.contains_key(&target),
            "case folding must be idempotent"
        );
        inverse.push((target, source));
    }
    inverse.sort_unstable();
    for class in inverse.chunk_by(|a, b| a.0 == b.0) {
        assert!(class.len() <= 3, "bounded RegExp equivalence class");
    }
    pairs(name, mappings);
    pairs(&format!("{name}_INVERSE"), inverse);
}

fn ranges(name: &str, mut intervals: Vec<(u32, u32)>) {
    assert!(!intervals.is_empty());
    intervals.sort_unstable();
    let mut merged = Vec::new();
    for (start, end) in intervals {
        if let Some((_, last)) = merged.last_mut() {
            assert!(*last < start);
            if *last + 1 == start {
                *last = end;
                continue;
            }
        }
        merged.push((start, end));
    }
    pairs(name, merged);
}

fn pairs(name: &str, values: impl IntoIterator<Item = (u32, u32)>) {
    println!("\nstatic {name}: &[(u32, u32)] = &[");
    for (left, right) in values {
        println!("    ({}, {}),", literal(left), literal(right));
    }
    println!("];");
}
