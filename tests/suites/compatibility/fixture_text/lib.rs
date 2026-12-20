//! Canonical `TextProto` for trusted migration tests. This codec preserves the
//! original atom order and widths; the interpreter still performs all validation.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::Write;
use std::io::{Error, ErrorKind};
use std::sync::LazyLock;
use std::vec::IntoIter;

use jillclimb::bytecode::{Instruction, ModuleEntry};
use jillclimb::{
    Atom, Checkpoint, Resource, SnapshotFieldKind as Kind, SnapshotReader,
    SnapshotStructure as Structure, SnapshotStructureCallback as StructureCallback, SnapshotWriter,
};
use jillclimb_fixture_packed as packed;
use sha2::{Digest, Sha256};

const PREFIX: &str = "# proto-file: snapshot.proto\n# proto-message: jillclimb.fixture.Fixture\n";

static SCHEMA: LazyLock<Schema> = LazyLock::new(Schema::new);

/// Buffer one test snapshot. Only the codec knows about protobuf, the
/// checkpoint envelope, or the placement of strings beside their slots.
#[derive(Default)]
pub struct Text {
    events: Vec<Event>,
    pending: Option<(&'static str, Kind)>,
}

impl Text {
    /// Encode a checkpoint from the host, never from the guest stream.
    ///
    /// # Panics
    /// The test writer must emit a complete snapshot matching the schema.
    pub fn encode(&self, checkpoint: &Checkpoint) -> Vec<u8> {
        let mut header = format!("checkpoint {{\n  logical_bytes: {}\n", checkpoint.bytes());
        for &resource in Resource::ALL {
            let used = checkpoint.budget().used(resource);
            if used != 0 {
                writeln!(header, "  {}: {used}", resource.name()).unwrap();
            }
        }
        header.push_str("}\n");
        self.render(&header)
    }

    fn render(&self, header: &str) -> Vec<u8> {
        assert!(self.pending.is_none());
        let digest = fingerprint(header, &self.events);
        let mut output = format!("{PREFIX}{header}stream_sha256: \"{digest}\"\n\n");
        let mut state = Formatter::default();
        let mut remaining = self.events.as_slice();
        while let Some((&event, tail)) = remaining.split_first() {
            remaining = tail;
            match event {
                Event::Begin("payload") => {
                    let count = remaining
                        .iter()
                        .position(|e| matches!(e, Event::End))
                        .unwrap();
                    let bytes: Vec<_> = remaining[..count].iter().map(Event::byte).collect();
                    remaining = &remaining[count + 1..];
                    writeln!(output, "{}payload {{", state.indent).unwrap();
                    packed::render(
                        &mut output,
                        &format!("{}  ", state.indent),
                        std::mem::take(&mut state.layout),
                        &bytes,
                    );
                    writeln!(output, "{}}}", state.indent).unwrap();
                }
                Event::Begin(name) => state.begin(&mut output, name),
                Event::End => state.end(&mut output),
                Event::Field("utf16_unit", Kind::U16, Atom::U16(n)) => state.pool.push(n),
                Event::Field("byte", Kind::U8, Atom::U8(first)) => {
                    let mut bytes = vec![first];
                    while let Some((Event::Field("byte", Kind::U8, Atom::U8(byte)), tail)) =
                        remaining.split_first()
                    {
                        bytes.push(*byte);
                        remaining = tail;
                    }
                    if state.inline == 0 {
                        output.push_str(&state.indent);
                    }
                    output.push_str("byte: ");
                    packed::quote(&mut output, &bytes);
                    state.separate(&mut output);
                }
                Event::Field(name, kind, atom) => state.field(&mut output, name, kind, atom),
            }
        }
        assert!(state.parents.is_empty());
        assert_eq!(state.pool.len(), state.cursor);
        output.into_bytes()
    }
}

impl SnapshotWriter for Text {
    type Error = Infallible;

    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|codec, event| {
        assert!(codec.pending.is_none());
        match event {
            Structure::Begin(name) => codec.events.push(Event::Begin(name)),
            Structure::End => codec.events.push(Event::End),
            Structure::Field(name, kind) => codec.pending = Some((name, kind)),
        }
        Ok(())
    });

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        let (name, kind) = self.pending.take().expect("unnamed snapshot field");
        self.events.push(Event::Field(name, kind, atom));
        Ok(())
    }
}

pub struct Input {
    events: Result<IntoIter<Event>, ErrorKind>,
}

impl Input {
    pub fn new(data: &[u8]) -> Self {
        Self {
            events: parse(data)
                .map(Vec::into_iter)
                .ok_or(ErrorKind::InvalidData),
        }
    }

    fn events(&mut self) -> Result<&mut IntoIter<Event>, Error> {
        self.events.as_mut().map_err(|err| Error::from(*err))
    }
}

impl SnapshotReader for Input {
    type Error = Error;

    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|codec, event| {
        let stream = codec.events()?;
        match (event, stream.as_slice().first()) {
            (Structure::Field(name, kind), Some(Event::Field(key, ty, _)))
                if name == *key && kind == *ty =>
            {
                return Ok(());
            }
            (Structure::Begin(name), Some(Event::Begin(key))) if name == *key => {}
            (Structure::End, Some(Event::End)) => {}
            (expected, found) => {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("expected {expected:?}, got {found:?}"),
                ));
            }
        }
        stream.next();
        Ok(())
    });

    fn read(&mut self) -> Result<Option<Atom>, Error> {
        for event in self.events()? {
            if let Event::Field(_, _, atom) = event {
                return Ok(Some(atom));
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug)]
enum Event {
    Begin(&'static str),
    End,
    Field(&'static str, Kind, Atom),
}

impl Event {
    fn byte(&self) -> u8 {
        let Self::Field("byte", Kind::U8, Atom::U8(byte)) = *self else {
            panic!("expected packed byte")
        };
        byte
    }
}

#[derive(Default)]
struct Formatter {
    parents: Vec<&'static str>,
    indent: String,
    inline: usize,
    layout: packed::Layout,
    pool: Vec<u16>,
    cursor: usize,
    slot_kind: u8,
    slot: usize,
    environment: usize,
    program: usize,
}

impl Formatter {
    fn begin(&mut self, out: &mut String, name: &'static str) {
        let parent = self.parents.last().copied().unwrap_or("Fixture");
        let field = SCHEMA
            .field(parent, name)
            .unwrap_or_else(|| panic!("{parent}.{name}"));
        self.parents.push(field.ty);
        if self.inline == 0 {
            out.push_str(&self.indent);
        }
        write!(out, "{name} {{").unwrap();
        if self.inline > 0
            || matches!(
                name,
                "slot"
                    | "environment"
                    | "argument"
                    | "register"
                    | "collection_slot"
                    | "module_record"
                    | "request"
                    | "reaction"
            )
        {
            self.inline += 1;
            out.push(' ');
        } else {
            out.push('\n');
            self.indent.push_str("  ");
        }
        let id = match name {
            "slot" => &mut self.slot,
            "environment" => &mut self.environment,
            "saved_program" => &mut self.program,
            _ => return,
        };
        if self.inline == 0 {
            out.push_str(&self.indent);
        }
        write!(out, "id: {}", *id + usize::from(name == "environment")).unwrap();
        *id += 1;
        self.separate(out);
    }

    fn separate(&self, out: &mut String) {
        out.push(if self.inline == 0 { '\n' } else { ' ' });
    }

    fn end(&mut self, out: &mut String) {
        self.parents.pop().unwrap();
        if self.inline > 0 {
            self.inline -= 1;
        } else {
            self.indent.truncate(self.indent.len() - 2);
            out.push_str(&self.indent);
        }
        out.push('}');
        self.separate(out);
    }

    fn field(&mut self, out: &mut String, name: &str, kind: Kind, atom: Atom) {
        let parent = *self.parents.last().unwrap();
        if self.inline == 0 {
            out.push_str(&self.indent);
        }
        write!(out, "{name}: ").unwrap();
        let value = match atom {
            Atom::U8(x) if kind == Kind::Flag => {
                assert!(x <= 1);
                out.push_str(if x == 0 { "false" } else { "true" });
                self.separate(out);
                return;
            }
            Atom::U8(x) => {
                if parent == "Slot" && name == "kind" {
                    self.slot_kind = x;
                }
                let ty = SCHEMA
                    .field(parent, name)
                    .unwrap_or_else(|| panic!("{parent}.{name}"))
                    .ty;
                if ty != "u8" {
                    out.push_str(SCHEMA.symbol(ty, x).unwrap_or_else(|| panic!("{ty} {x}")));
                    self.separate(out);
                    return;
                }
                u64::from(x)
            }
            Atom::U16(x) => u64::from(x),
            Atom::U32(x) => u64::from(x),
            Atom::U64(x) => x,
        };
        write!(out, "{value}").unwrap();
        if parent == "Program" {
            let n = value as usize;
            match name {
                "source_bytes" => self.layout.source_bytes = n,
                "constant_count" => self.layout.constant_count = n,
                "instruction_count" => self.layout.instruction_count = n,
                "function_count" => self.layout.function_count = n,
                "module_entry_count" => self.layout.module_entry_count = n,
                "text_units" => self.layout.text_units = n,
                _ => {}
            }
        }
        // A span can cross the frontier or skip units held by later views.
        // Emit all newly covered units here so the pool stays in order.
        if parent == "Slot" && name == "string_end" && matches!(self.slot_kind, 1 | 106 | 109) {
            let end = value as usize;
            let units = &self.pool[self.cursor..end];
            if let Ok(text) = String::from_utf16(units) {
                out.push_str(" text: ");
                packed::quote(out, text.as_bytes());
            } else {
                out.push_str(" utf16_le: ");
                packed::quote(
                    out,
                    &units
                        .iter()
                        .flat_map(|u| u.to_le_bytes())
                        .collect::<Vec<_>>(),
                );
            }
            self.cursor = end;
        }
        self.separate(out);
    }
}

// Index the flat declarations in our test schema once. This is not a
// general .proto compiler. Keep one field or enum constant per line.
#[derive(Default)]
struct Schema {
    messages: HashMap<&'static str, HashMap<&'static str, Field>>,
    enums: HashMap<&'static str, Vec<(&'static str, u8)>>,
}

impl Schema {
    fn new() -> Self {
        let mut schema = Self::default();
        let mut scope = "";
        let program = include_str!("packed.proto").lines();
        for line in include_str!("snapshot.proto").lines().chain(program) {
            let row = line.trim();
            if row.is_empty() || row.starts_with("//") {
                continue;
            }
            let mut words = row.split_ascii_whitespace();
            match words.next().unwrap() {
                "message" => {
                    scope = words.next().unwrap();
                    schema.messages.entry(scope).or_default();
                }
                "enum" if row.ends_with('}') => {}
                "enum" => {
                    scope = words.next().unwrap();
                    schema.enums.entry(scope).or_default();
                }
                "}" => scope = "",
                _ if scope.is_empty() || scope == "Checkpoint" => {}
                _ if row.starts_with("oneof ") => {}
                name if schema.enums.contains_key(scope) => {
                    let tag = words.nth(1).unwrap().trim_end_matches(';');
                    schema
                        .enums
                        .get_mut(scope)
                        .unwrap()
                        .push((name, tag.parse().unwrap()));
                }
                label => {
                    let ty = match label {
                        "required" | "optional" | "repeated" => words.next().unwrap(),
                        _ => label,
                    };
                    let name = words.next().unwrap();
                    let number = words.nth(1).unwrap().trim_end_matches(';').parse().unwrap();
                    let ty = if row.ends_with("[(atom_bits) = 8];") {
                        "u8"
                    } else if row.ends_with("[(atom_bits) = 16];") {
                        "u16"
                    } else {
                        ty
                    };
                    // Field numbers are permanent. Adjacent writers can insert
                    // alternatives at the same place in the atom stream.
                    let fields = schema.messages.get_mut(scope).unwrap();
                    assert!(fields.values().all(|field| field.number != number));
                    let field = Field {
                        position: fields.len() + 1,
                        name,
                        ty,
                        number,
                        repeated: label == "repeated",
                    };
                    assert!(fields.insert(name, field).is_none());
                }
            }
        }
        // The packed writer gets field names directly from the instruction
        // inventory. A new operand must also be legal in the published schema.
        for (message, layouts) in [
            ("Instruction", Instruction::LAYOUTS),
            ("ModuleEntry", ModuleEntry::LAYOUTS),
        ] {
            for layout in layouts {
                for name in layout.words {
                    assert_eq!(
                        schema.messages[message][name].ty, "uint32",
                        "{message}.{name}"
                    );
                }
                if let Some(selector) = &layout.selector {
                    let ty = if selector.is_flag { "bool" } else { "string" };
                    assert_eq!(
                        schema.messages[message][selector.name].ty, ty,
                        "{}",
                        selector.name
                    );
                }
            }
        }
        schema
    }

    fn field(&self, parent: &str, name: &str) -> Option<&Field> {
        self.messages.get(parent)?.get(name)
    }

    fn symbol(&self, ty: &str, tag: u8) -> Option<&'static str> {
        let values = self.enums.get(ty)?;
        Some(values.iter().find(|(_, n)| *n == tag)?.0)
    }
}

struct Field {
    name: &'static str,
    ty: &'static str,
    number: u32,
    position: usize,
    repeated: bool,
}

impl Field {
    fn scalar(&self, value: &str) -> Option<(Kind, Atom)> {
        Some(match self.ty {
            "bool" => (Kind::Flag, Atom::U8(u8::from(value.parse::<bool>().ok()?))),
            "u8" => (Kind::U8, Atom::U8(value.parse().ok()?)),
            "u16" => (Kind::U16, Atom::U16(value.parse().ok()?)),
            "uint32" => (Kind::U32, Atom::U32(value.parse().ok()?)),
            "uint64" => (Kind::U64, Atom::U64(value.parse().ok()?)),
            ty => {
                let variants = SCHEMA.enums.get(ty)?;
                let (_, tag) = variants.iter().find(|(name, _)| *name == value)?;
                (Kind::U8, Atom::U8(*tag))
            }
        })
    }
}

/// Split trusted test metadata from the record stream.
///
/// # Panics
/// Only use with checked-in fixtures.
pub fn split(file: &[u8]) -> (&str, &[u8]) {
    let (metadata, body) = str::from_utf8(file).unwrap().split_once("\n\n").unwrap();
    let (header, _) = metadata
        .strip_prefix(PREFIX)
        .unwrap()
        .split_once("stream_sha256: ")
        .unwrap();
    (
        header
            .strip_prefix("checkpoint {\n")
            .unwrap()
            .strip_suffix("}\n")
            .unwrap(),
        body.as_bytes(),
    )
}

/// Check that the decoded historical stream and checkpoint still have
/// their original digest, and re-encode to exactly the same `TextProto`.
///
/// # Panics
/// Rejects changes to the frozen writer's fields or noncanonical text.
pub fn verify(file: &[u8]) {
    let (fields, body) = split(file);
    let events = parse(body).expect("invalid snapshot textproto");
    let text = Text {
        events,
        pending: None,
    };
    let rebuilt = text.render(&format!("checkpoint {{\n{fields}}}\n"));
    assert!(
        file == rebuilt,
        "snapshot digest or canonical encoding changed"
    );
}

// A change to the host's record layout or the interpreter's tag inventory
// must not silently reinterpret an old program. Hash widths as well as values.
fn fingerprint(header: &str, events: &[Event]) -> String {
    let mut bytes = Vec::new();
    for event in events {
        if let Event::Field(_, _, atom) = event {
            match atom {
                Atom::U8(x) => bytes.extend([1, *x]),
                Atom::U16(x) => {
                    bytes.push(2);
                    bytes.extend(x.to_le_bytes());
                }
                Atom::U32(x) => {
                    bytes.push(4);
                    bytes.extend(x.to_le_bytes());
                }
                Atom::U64(x) => {
                    bytes.push(8);
                    bytes.extend(x.to_le_bytes());
                }
            }
        }
    }
    let mut hash = Sha256::new();
    hash.update(header.as_bytes());
    hash.update(bytes);
    base16ct::lower::encode_string(&hash.finalize())
}

// Only the canonical subset emitted above is accepted. The host can inspect
// the original atoms independently of a decoder (including the cache tests).
fn parse(data: &[u8]) -> Option<Vec<Event>> {
    let mut lines = str::from_utf8(data.strip_suffix(b"\n")?).ok()?.lines();
    let mut events = Vec::new();
    let mut stack = vec![("Fixture", 0)];
    let mut units = Vec::new();
    let mut pool_start = None;
    let mut slots = 0;
    let mut programs = 0;
    let mut environments = 1;
    while let Some(line) = lines.next() {
        let mut row = line.trim();
        while !row.is_empty() {
            if let Some(rest) = row.strip_prefix('}') {
                let (ty, _) = stack.pop()?;
                if ty == "Realm" {
                    slots = 0;
                    environments = 1;
                    programs = 0;
                }
                if ty == "Heap" && !units.is_empty() {
                    let start = pool_start.take()?;
                    events.splice(start..start, units.drain(..));
                }
                events.push(Event::End);
                row = rest.trim_start();
                continue;
            }
            let (key, tail) = row.split_once(' ')?;
            let (ty, previous) = stack.last_mut()?;
            let field = SCHEMA.field(ty, key.trim_end_matches(':'))?;
            if *ty != "Fixture"
                && (*previous > field.position || (*previous == field.position && !field.repeated))
            {
                return None;
            }
            *previous = field.position;
            if !key.ends_with(':') {
                row = tail.trim_start().strip_prefix('{')?.trim_start();
                events.push(Event::Begin(field.name));
                if field.ty == "Payload" {
                    if !row.is_empty() {
                        return None;
                    }
                    events.extend(
                        packed::parse(&mut lines)
                            .ok()?
                            .into_iter()
                            .map(|b| Event::Field("byte", Kind::U8, Atom::U8(b))),
                    );
                    events.push(Event::End);
                } else {
                    stack.push((field.ty, 0));
                }
                continue;
            }
            if matches!(field.ty, "string" | "bytes") {
                let (bytes, rest) = packed::quoted(tail)?;
                row = rest.trim_start();
                match field.name {
                    "byte" => events.extend(
                        bytes
                            .into_iter()
                            .map(|b| Event::Field("byte", Kind::U8, Atom::U8(b))),
                    ),
                    "text" => units.extend(str::from_utf8(&bytes).ok()?.encode_utf16().map(unit)),
                    "utf16_le" => {
                        let (pairs, []) = bytes.as_chunks::<2>() else {
                            return None;
                        };
                        units.extend(pairs.iter().map(|pair| unit(u16::from_le_bytes(*pair))));
                    }
                    _ => return None,
                }
                continue;
            }
            let (value, rest) = tail.split_once(' ').unwrap_or((tail, ""));
            row = rest.trim_start();
            if field.name == "id" && field.ty == "uint32" {
                let id = match *ty {
                    "Slot" => Some(&mut slots),
                    "SavedProgram" => Some(&mut programs),
                    "Environment" => Some(&mut environments),
                    _ => None,
                };
                if let Some(id) = id {
                    if value.parse::<usize>().ok()? != *id {
                        return None;
                    }
                    *id += 1;
                    continue;
                }
            }
            let (kind, atom) = field.scalar(value)?;
            events.push(Event::Field(field.name, kind, atom));
            if field.name == "utf16_count" {
                pool_start = Some(events.len());
            }
        }
    }
    (stack.len() == 1 && !events.is_empty()).then_some(events)
}

fn unit(n: u16) -> Event {
    Event::Field("utf16_unit", Kind::U16, Atom::U16(n))
}
