#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;

use jillclimb_character::{
    is_identifier_part, is_identifier_start, is_line_terminator, is_white_space,
};

/// Every scalar, including each gap between ranges, obeys the Unicode
/// identifier properties with exactly the additions from ECMA-262 §12.7.
#[test]
fn identifiers() {
    let source = fs::read_to_string(env::var_os("PROPERTIES").unwrap()).unwrap();
    let mut start = vec![false; 0x11_0000];
    let mut part = vec![false; 0x11_0000];
    for line in source.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(range) = fields.next() else {
            continue;
        };
        if fields.next() != Some(";") {
            continue;
        }
        let target = match fields.next() {
            Some("ID_Start") => &mut start,
            Some("ID_Continue") => &mut part,
            _ => continue,
        };
        let (first, last) = range.split_once("..").unwrap_or((range, range));
        let first = usize::from_str_radix(first, 16).unwrap();
        let last = usize::from_str_radix(last, 16).unwrap();
        target[first..=last].fill(true);
    }
    for c in '\0'..=char::MAX {
        let i = c as usize;
        assert_eq!(
            is_identifier_start(c),
            start[i] || c == '$' || c == '_',
            "{c:?}"
        );
        assert_eq!(is_identifier_part(c), part[i] || c == '$', "{c:?}");
    }
}

/// ECMAScript distinguishes line terminators from space separators. The
/// union used by string trimming excludes U+0085 and includes U+FEFF.
#[test]
fn spacing() {
    let source = fs::read_to_string(env::var_os("UNICODE_DATA").unwrap()).unwrap();
    let mut spaces = vec![false; 0x11_0000];
    for line in source.lines() {
        let mut fields = line.split(';');
        let point = fields.next().unwrap();
        if fields.nth(1) == Some("Zs") {
            spaces[usize::from_str_radix(point, 16).unwrap()] = true;
        }
    }
    for c in '\0'..=char::MAX {
        let i = c as usize;
        assert_eq!(
            is_white_space(c),
            spaces[i] || matches!(i, 9 | 11 | 12 | 0xfeff),
            "{c:?}"
        );
        assert_eq!(
            is_line_terminator(c),
            matches!(i, 10 | 13 | 0x2028 | 0x2029),
            "{c:?}"
        );
    }
}
