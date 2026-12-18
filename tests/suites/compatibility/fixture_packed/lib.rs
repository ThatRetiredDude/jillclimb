//! Lossless projection of a writer's packed image, not a re-export of migrated code.
#![forbid(unsafe_code)]

use std::fmt::Write;
use std::io::{Error, ErrorKind};
use std::str::{FromStr, Lines};

use jillclimb_records::{
    CONSTANT_BYTES, Constant, Encoding, FUNCTION_BYTES, Function, FunctionKind, INSTRUCTION_BYTES,
    Instruction, Limbs, MODULE_ENTRY_BYTES, ModuleEntry, RecordLayout, Text,
};

#[derive(Default)]
pub struct Layout {
    pub source_bytes: usize,
    pub text_units: usize,
    pub constant_count: usize,
    pub function_count: usize,
    pub module_entry_count: usize,
    pub instruction_count: usize,
}

// Fixtures use one packed record per line, in wire order. Require the exact
// field list for each variant rather than defaulting missing words to zero.
struct Row<'a>(&'a str);

impl<'a> Row<'a> {
    fn field(&mut self, name: &str) -> Option<&'a str> {
        let value = self.0.strip_prefix(name)?.strip_prefix(": ")?;
        let (head, rest) = value.split_once(' ').unwrap_or((value, ""));
        self.0 = rest;
        Some(head)
    }

    fn number<T>(&mut self, name: &str) -> Option<T>
    where
        T: FromStr,
    {
        self.field(name)?.parse().ok()
    }

    fn symbol(&mut self, name: &str) -> Option<&'a str> {
        self.field(name)?.strip_prefix('"')?.strip_suffix('"')
    }

    fn constant(&mut self, pool: &mut Vec<u8>) -> Option<Constant> {
        if let Some((kind @ ("string_range" | "bigint_range"), fields)) = self.0.split_once(" { ") {
            self.0 = fields.strip_suffix(" }")?;
            let start = self.number("start_units")?;
            let len = self.number("length")?;
            return Some(if kind == "string_range" {
                Constant::String(Text { start, len })
            } else {
                Constant::BigInt(Limbs { start, len })
            });
        }
        if let Some(rest) = self.0.strip_prefix("padding_le: ") {
            let (padding, rest) = quoted(rest)?;
            pool.extend(padding);
            self.0 = rest.strip_prefix(' ')?;
        }
        let start = u32::try_from(pool.len() / 2).ok()?;
        let (name, value) = self.0.split_once(": ")?;
        self.0 = "";
        match name {
            "special" if value == "UNDEFINED" => Some(Constant::Undefined),
            "special" if value == "NULL_VALUE" => Some(Constant::Null),
            "boolean" => Some(Constant::Boolean(value.parse().ok()?)),
            "number_bits" => Some(Constant::Number(f64::from_bits(value.parse().ok()?))),
            "text" | "utf16_le" | "bigint_limbs_le" => {
                let mut bytes = unquote(value)?;
                if name == "text" {
                    bytes = str::from_utf8(&bytes)
                        .ok()?
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect();
                }
                let width = if name == "bigint_limbs_le" { 4 } else { 2 };
                if !bytes.len().is_multiple_of(width) || !pool.len().is_multiple_of(2) {
                    return None;
                }
                let len = u32::try_from(bytes.len() / width).ok()?;
                pool.extend(bytes);
                if name == "bigint_limbs_le" {
                    Some(Constant::BigInt(Limbs { start, len }))
                } else {
                    Some(Constant::String(Text { start, len }))
                }
            }
            _ => None,
        }
    }

    fn function(&mut self, slot: &mut [u8]) -> Option<()> {
        slot[0] = tag(FunctionKind::TAGS, self.symbol("kind")?)?;
        slot[1] = u8::from(self.number::<bool>("strict")?);
        let entry = self.number::<u32>("entry_pc")?;
        let registers = self.number("registers")?;
        let length = self.number("length")?;
        let name = if self.0.starts_with("name_constant:") {
            slot[1] |= 2;
            self.number("name_constant")?
        } else {
            0
        };
        let start = self.number("source_start")?;
        let end = self.number("source_end")?;
        let words = [entry, registers, length, name, start, end];
        for (dst, value) in slot[2..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = value.to_le_bytes();
        }
        Some(())
    }

    fn record(&mut self, layouts: &[RecordLayout], slot: &mut [u8]) -> Option<()> {
        let opcode = self.symbol("opcode")?;
        let layout = layouts.iter().find(|l| l.name == opcode)?;
        slot[0] = layout.tag;
        for (word, name) in slot[2..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(layout.words)
        {
            *word = self.number::<u32>(name)?.to_le_bytes();
        }
        if let Some(selector) = &layout.selector {
            let symbol = if selector.is_flag {
                self.field(selector.name)?
            } else {
                self.symbol(selector.name)?
            };
            slot[1] = tag(selector.variants, symbol)?;
        }
        Some(())
    }
}

/// Render a packed image before migration.
///
/// # Panics
/// The layout must describe a complete program from a supported writer.
pub fn render(out: &mut String, indent: &str, layout: Layout, bytes: &[u8]) {
    let (source, bytes) = bytes.split_at(layout.source_bytes);
    let (pool, bytes) = bytes.split_at(layout.text_units * 2);
    let (constants, bytes) = bytes.split_at(layout.constant_count * CONSTANT_BYTES);
    let (functions, bytes) = bytes.split_at(layout.function_count * FUNCTION_BYTES);
    let (entries, instructions) = bytes.split_at(layout.module_entry_count * MODULE_ENTRY_BYTES);
    assert_eq!(
        instructions.len(),
        layout.instruction_count * INSTRUCTION_BYTES
    );
    for line in source.split_inclusive(|&b| b == b'\n') {
        write!(out, "{indent}source_line: ").unwrap();
        quote(out, line);
        out.push('\n');
    }
    let mut cursor = 0;
    for (id, slot) in constants.as_chunks::<CONSTANT_BYTES>().0.iter().enumerate() {
        write!(out, "{indent}constant {{ id: {id} ").unwrap();
        constant(out, Constant::decode(slot).unwrap(), pool, &mut cursor);
        out.push_str(" }\n");
    }
    // A final BigInt can reserve more limbs than its magnitude needs.
    if cursor < pool.len() {
        write!(out, "{indent}pool_tail_le: ").unwrap();
        quote(out, &pool[cursor..]);
        out.push('\n');
    }
    for (id, slot) in functions.as_chunks::<FUNCTION_BYTES>().0.iter().enumerate() {
        let f = Function::decode(slot).unwrap();
        let kind = variant(FunctionKind::TAGS, slot[0]);
        write!(
            out,
            "{indent}function {{ id: {id} kind: \"{kind}\" strict: {} entry_pc: {} registers: {} length: {}",
            f.strict, f.entry.0, f.registers, f.length
        ).unwrap();
        if let Some(name) = f.name {
            write!(out, " name_constant: {}", name.0).unwrap();
        }
        writeln!(
            out,
            " source_start: {} source_end: {} }}",
            f.source_start, f.source_end
        )
        .unwrap();
    }
    for (id, slot) in entries
        .as_chunks::<MODULE_ENTRY_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        write!(out, "{indent}module_entry {{ id: {id}").unwrap();
        record(out, ModuleEntry::LAYOUTS, slot);
    }
    for (pc, slot) in instructions
        .as_chunks::<INSTRUCTION_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        write!(out, "{indent}instruction {{ pc: {pc}").unwrap();
        record(out, Instruction::LAYOUTS, slot);
    }
}

fn constant(out: &mut String, value: Constant, pool: &[u8], cursor: &mut usize) {
    let (start, len, bigint) = match value {
        Constant::Undefined => return out.push_str("special: UNDEFINED"),
        Constant::Null => return out.push_str("special: NULL_VALUE"),
        Constant::Boolean(b) => return write!(out, "boolean: {b}").unwrap(),
        Constant::Number(n) => return write!(out, "number_bits: {}", n.to_bits()).unwrap(),
        Constant::BigInt(limbs) => (limbs.start, limbs.len, true),
        Constant::String(text) => (text.start, text.len, false),
        _ => panic!("unknown constant"),
    };
    // A cache may share, overlap or reorder ranges. Never copy the
    // referenced bytes twice. Padding or the tail covers any unseen suffix.
    if (start as usize) < *cursor / 2 {
        let name = if bigint {
            "bigint_range"
        } else {
            "string_range"
        };
        write!(out, "{name} {{ start_units: {start} length: {len} }}").unwrap();
        return;
    }
    let start = start as usize * 2;
    if start != *cursor {
        out.push_str("padding_le: ");
        quote(out, &pool[*cursor..start]);
        out.push(' ');
    }
    *cursor = start + len as usize * if bigint { 4 } else { 2 };
    let data = &pool[start..*cursor];
    if bigint {
        out.push_str("bigint_limbs_le: ");
    } else {
        let units = data
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes);
        if let Ok(text) = char::decode_utf16(units).collect::<Result<String, _>>() {
            out.push_str("text: ");
            quote(out, text.as_bytes());
            return;
        }
        out.push_str("utf16_le: ");
    }
    quote(out, data);
}

fn record(out: &mut String, layouts: &[RecordLayout], slot: &[u8]) {
    let layout = layouts.iter().find(|l| l.tag == slot[0]).unwrap();
    write!(out, " opcode: \"{}\"", layout.name).unwrap();
    let words = slot[2..].as_chunks::<4>().0;
    for (name, &word) in layout.words.iter().zip(words) {
        write!(out, " {name}: {}", u32::from_le_bytes(word)).unwrap();
    }
    assert!(words[layout.words.len()..].iter().all(|w| *w == [0; 4]));
    if let Some(selector) = &layout.selector {
        let value = variant(selector.variants, slot[1]);
        write!(out, " {}: ", selector.name).unwrap();
        if selector.is_flag {
            out.push_str(value);
        } else {
            quote(out, value.as_bytes());
        }
    } else {
        assert_eq!(slot[1], 0);
    }
    out.push_str(" }\n");
}

fn tag(variants: &[(&str, u8)], name: &str) -> Option<u8> {
    variants.iter().find(|v| v.0 == name).map(|v| v.1)
}

fn variant(variants: &[(&'static str, u8)], tag: u8) -> &'static str {
    variants.iter().find(|v| v.1 == tag).unwrap().0
}

/// Reconstruct the original packed image.
///
/// # Errors
/// Rejects records that do not match the packed layout.
pub fn parse(lines: &mut Lines<'_>) -> Result<Vec<u8>, Error> {
    payload(lines).ok_or_else(|| Error::new(ErrorKind::InvalidData, "invalid packed program"))
}

fn payload(lines: &mut Lines<'_>) -> Option<Vec<u8>> {
    let mut lines = lines.map(str::trim).peekable();
    let mut image = Vec::new();
    while let Some(line) = lines.next_if(|line| line.starts_with("source_line: ")) {
        image.extend(unquote(line.strip_prefix("source_line: ")?)?);
    }
    let mut pool = Vec::new();
    let mut records = Vec::new();
    for (section, width) in [
        ("constant", CONSTANT_BYTES),
        ("function", FUNCTION_BYTES),
        ("module_entry", MODULE_ENTRY_BYTES),
        ("instruction", INSTRUCTION_BYTES),
    ] {
        let id = if section == "instruction" { "pc" } else { "id" };
        for next in 0.. {
            let Some(line) = lines.next_if(|line| line.starts_with(section)) else {
                break;
            };
            let mut row = Row(line
                .strip_prefix(section)?
                .strip_prefix(" { ")?
                .strip_suffix(" }")?);
            if row.number::<usize>(id)? != next {
                return None;
            }
            let start = records.len();
            records.resize(start + width, 0);
            let slot = &mut records[start..];
            match section {
                "constant" => row.constant(&mut pool)?.encode(slot)?,
                "function" => row.function(slot)?,
                "module_entry" => row.record(ModuleEntry::LAYOUTS, slot)?,
                "instruction" => row.record(Instruction::LAYOUTS, slot)?,
                _ => return None,
            }
            if !row.0.is_empty() {
                return None;
            }
        }
        if section == "constant"
            && let Some(line) = lines.next_if(|line| line.starts_with("pool_tail_le: "))
        {
            pool.extend(unquote(line.strip_prefix("pool_tail_le: ")?)?);
        }
    }
    if lines.next()? != "}" {
        return None;
    }
    image.extend(pool);
    image.extend(records);
    Some(image)
}

/// `TextProto` bytes use two-digit hex escapes for bytes without a UTF-8 spelling.
pub fn quote(out: &mut String, bytes: &[u8]) {
    out.push('"');
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\0'..='\x1f' | '\x7f' => write!(out, "\\x{:02x}", c as u8).unwrap(),
                _ => out.push(c),
            }
        }
        for byte in chunk.invalid() {
            write!(out, "\\x{byte:02x}").unwrap();
        }
    }
    out.push('"');
}

fn unquote(value: &str) -> Option<Vec<u8>> {
    let (bytes, rest) = quoted(value)?;
    rest.is_empty().then_some(bytes)
}

pub fn quoted(value: &str) -> Option<(Vec<u8>, &str)> {
    let mut input = value.strip_prefix('"')?.as_bytes().iter().copied();
    let mut data = Vec::new();
    while let Some(byte) = input.next() {
        match byte {
            b'"' => return Some((data, &value[value.len() - input.len()..])),
            b'\\' => data.push(match input.next()? {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                b'\\' => b'\\',
                b'"' => b'"',
                b'x' => {
                    let digits = [input.next()?, input.next()?];
                    u8::from_str_radix(str::from_utf8(&digits).ok()?, 16).ok()?
                }
                _ => return None,
            }),
            _ => data.push(byte),
        }
    }
    None
}
