//! Encode Unicode boundary and locale tailoring properties as sorted runs.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, BufWriter, Write};

struct Property {
    name: &'static str,
    ty: &'static str,
    ranges: Vec<(u32, u32, String)>,
}

impl Property {
    fn new(name: &'static str, ty: &'static str, input: &str, selector: Option<&str>) -> Self {
        let mut ranges = Vec::new();
        for line in input.lines() {
            let data = line.split('#').next().unwrap().trim();
            if data.is_empty() {
                continue;
            }
            let mut fields = data.split(';').map(str::trim);
            let range = fields.next().unwrap();
            if let Some(field) = selector
                && fields.next().unwrap() != field
            {
                continue;
            }
            let value = if ty == "bool" {
                String::from("true")
            } else {
                let value = fields.next().unwrap().replace('_', "");
                assert!(value.bytes().all(|byte| byte.is_ascii_alphabetic()));
                let value = match value.as_str() {
                    "CR" => "Cr",
                    "LF" => "Lf",
                    "LV" => "Lv",
                    "LVT" => "Lvt",
                    "ZWJ" => "Zwj",
                    other => other,
                };
                format!("{ty}::{value}")
            };
            assert!(fields.next().is_none());
            let (start, end) = range.split_once("..").unwrap_or((range, range));
            let start = u32::from_str_radix(start, 16).unwrap();
            let end = u32::from_str_radix(end, 16).unwrap();
            assert!(start <= end && end <= 0x10_ffff);
            ranges.push((start, end, value));
        }
        assert!(!ranges.is_empty());
        ranges.sort_unstable();
        Self { name, ty, ranges }
    }

    fn emit_table(&self, output: &mut impl Write) -> io::Result<()> {
        let ty = self.ty;
        let default = if ty == "bool" {
            String::from("false")
        } else {
            format!("{ty}::Other")
        };
        let mut previous = &default;
        let mut next = 0;
        writeln!(output, "    {}: &[", self.name)?;
        for (start, end, value) in &self.ranges {
            assert!(next <= *start);
            if next < *start {
                if next > 0 {
                    writeln!(output, "        ({:#x}, {previous}),", next - 1)?;
                }
                previous = &default;
            }
            if previous != value && *start > 0 {
                writeln!(output, "        ({:#x}, {previous}),", start - 1)?;
            }
            next = end + 1;
            previous = value;
        }
        writeln!(output, "        ({:#x}, {previous}),\n    ],", next - 1)
    }
}

fn main() -> io::Result<()> {
    let mut inputs = env::args_os().skip(1);
    let grapheme = fs::read_to_string(inputs.next().unwrap())?;
    let word = fs::read_to_string(inputs.next().unwrap())?;
    let sentence = fs::read_to_string(inputs.next().unwrap())?;
    let derived = fs::read_to_string(inputs.next().unwrap())?;
    let emoji = fs::read_to_string(inputs.next().unwrap())?;
    let scripts = fs::read_to_string(inputs.next().unwrap())?;
    let props = fs::read_to_string(inputs.next().unwrap())?;
    assert!(inputs.next().is_none());
    let properties = [
        Property::new("grapheme", "Gb", &grapheme, None),
        Property::new("word", "Wb", &word, None),
        Property::new("sentence", "Sb", &sentence, None),
        Property::new("conjunct", "Conjunct", &derived, Some("InCB")),
        Property::new("alphabetic", "bool", &derived, Some("Alphabetic")),
        Property::new("hiragana", "bool", &scripts, Some("Hiragana")),
        Property::new("ideographic", "bool", &props, Some("Ideographic")),
        Property::new(
            "pictographic",
            "bool",
            &emoji,
            Some("Extended_Pictographic"),
        ),
    ];

    let mut output = BufWriter::new(io::stdout().lock());
    writeln!(output, "Tables {{")?;
    for property in &properties {
        property.emit_table(&mut output)?;
    }
    writeln!(output, "}}")?;
    output.flush()
}
