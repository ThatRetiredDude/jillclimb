//! Unicode normalization and default text segmentation through JavaScript.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::env;
use std::fmt::Write;
use std::fs;

use jillclimb_harness::{Ordered, Result, Suite};

fn probe(suite: &mut Suite, id: &str, script: &str) -> Result<()> {
    let result = suite.request("script", &[script.as_bytes()])?;
    suite.record(id, result == "ok", &result)
}

fn data(line: &str) -> &str {
    let (body, _) = line.split_once('#').unwrap_or((line, ""));
    body.trim()
}

fn code_point(hex: &str) -> Result<u32> {
    let value = u32::from_str_radix(hex, 16)?;
    if value > 0x10_ffff {
        return Err(format!("invalid Unicode code point {hex}").into());
    }
    Ok(value)
}

fn normalization(suite: &mut Ordered) -> Result<()> {
    let mut listed = BTreeSet::new();
    let mut part_one = false;
    let input = fs::read_to_string(env::var("NORMALIZATION")?)?;
    for (index, line) in input.lines().enumerate() {
        let row = data(line);
        if row.is_empty() {
            continue;
        }
        if row.starts_with("@Part") {
            part_one = row == "@Part1";
            continue;
        }
        let columns: Vec<_> = row.split_terminator(';').collect();
        let [source, _, _, _, _] = columns.as_slice() else {
            return Err(format!("invalid normalization row {row}").into());
        };
        if part_one {
            listed.insert(code_point(source)?);
        }

        // Use the file's one-based column numbering in the 20 UAX #15 equations.
        let mut script = String::from("const c = [null");
        for column in columns {
            script.push_str(", '");
            for hex in column.split_whitespace() {
                write!(script, "\\u{{{:X}}}", code_point(hex)?)?;
            }
            script.push('\'');
        }
        script.push_str(
            "];
            for (let i = 1; i <= 5; i++) {
                const s = c[i];
                if (s.normalize('NFC') !== c[i <= 3 ? 2 : 4] ||
                    s.normalize('NFD') !== c[i <= 3 ? 3 : 5] ||
                    s.normalize('NFKC') !== c[4] ||
                    s.normalize('NFKD') !== c[5]) throw new Error();
            }",
        );
        let id = format!("row/{}", index + 1);
        suite.submit("script", &[script.as_bytes()], id, "ok")?;
    }
    identities(suite, &listed)
}

fn identities(suite: &mut Ordered, listed: &BTreeSet<u32>) -> Result<()> {
    // UnicodeData encodes large ranges with a consecutive First/Last pair.
    // Include private-use code points and lone surrogates via JS escapes.
    let input = fs::read_to_string(env::var("UNICODE_DATA")?)?;
    let mut lines = input.lines();
    while let Some(line) = lines.next() {
        let (hex, rest) = line.split_once(';').ok_or("missing UnicodeData name")?;
        let first = code_point(hex)?;
        let mut last = first;
        if let Some((name, _)) = rest.split_once(", First>;") {
            let end = lines.next().ok_or("missing UnicodeData range end")?;
            let (hex, rest) = end.split_once(';').ok_or("missing UnicodeData name")?;
            last = code_point(hex)?;
            if last <= first || !rest.starts_with(&format!("{name}, Last>;")) {
                return Err(format!("invalid UnicodeData range {name}").into());
            }
        } else if rest.contains(", Last>;") {
            return Err("missing UnicodeData range start".into());
        }
        for point in first..=last {
            if listed.contains(&point) {
                continue;
            }
            let script = format!(
                "const s = '\\u{{{point:X}}}';
                if (s.normalize('NFC') !== s || s.normalize('NFD') !== s ||
                    s.normalize('NFKC') !== s || s.normalize('NFKD') !== s) throw new Error();"
            );
            let id = format!("identity/U+{point:04X}");
            suite.submit("script", &[script.as_bytes()], id, "ok")?;
        }
    }
    Ok(())
}

fn segmentation(suite: &mut Suite, kind: &str) -> Result<()> {
    let input = fs::read_to_string(env::var(kind.to_ascii_uppercase())?)?;
    for (index, line) in input.lines().enumerate() {
        let row = data(line);
        if row.is_empty() {
            continue;
        }
        let mut tokens = row.split_whitespace();
        if tokens.next() != Some("÷") {
            return Err(format!("missing start boundary in {row}").into());
        }
        let mut text = String::new();
        let mut breaks = vec![0];
        let mut offset = 0;
        while let Some(hex) = tokens.next() {
            let point = code_point(hex)?;
            write!(text, "\\u{{{point:X}}}")?;
            // Intl.Segmenter indices count UTF-16 code units.
            offset += if point > 0xffff { 2 } else { 1 };
            match tokens.next() {
                Some("÷") => breaks.push(offset),
                Some("×") => {}
                _ => return Err(format!("invalid boundary marker in {row}").into()),
            }
        }
        if breaks.last() != Some(&offset) {
            return Err(format!("missing end boundary in {row}").into());
        }
        let script = format!(
            "const s = '{text}';
            const breaks = {breaks:?};
            const segmenter = new Intl.Segmenter('und', {{granularity: '{kind}'}});
            let i = 0;
            for (const part of segmenter.segment(s)) {{
                if (part.index !== breaks[i] ||
                    part.segment !== s.slice(breaks[i], breaks[i + 1])) throw new Error();
                i++;
            }}
            if (i !== breaks.length - 1) throw new Error();"
        );
        probe(suite, &format!("{kind}/{}", index + 1), &script)?;
    }
    Ok(())
}

/// Check the Unicode defaults. Locale tailoring allowed by ECMA-402 can
/// diverge from UAX #29, even for the undetermined language tag.
#[test]
fn run() -> Result<()> {
    match env::var("SUITE_MODE")?.as_str() {
        "normalization" => {
            let mut suite = Ordered::sharded(4)?;
            normalization(&mut suite)?;
            suite.finish()
        }
        "segmentation" => {
            let mut suite = Suite::start()?;
            for kind in ["grapheme", "word", "sentence"] {
                segmentation(&mut suite, kind)?;
            }
            suite.finish()
        }
        _ => Err("unknown Unicode suite".into()),
    }
}
