//! ECMA-262 JSON serialization. Size and write the same text with a fallible
//! sink. The second pass reads only immutable values and cannot run guest code.

#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;

use array_like::element;
use call::{BuiltinStep, Call, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind, OwnKeys};
use intrinsic::Intrinsic;
use json::{Record, Slot};
use policy::{Budget, Fault, Reservation, Resource};
use value::{ObjectId, PropertyKey, StringId, Value};

/// Storage for JSON parse and serialization records, live only for the duration of the call.
pub trait JsonHost: HeapHost {
    type JsonBuffer: AsRef<[JsonRecord]> + AsMut<[JsonRecord]>;

    fn json_buffer(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::JsonBuffer, Self::Error>>;
}

/// Opaque scratch, overwritten before use.
#[derive(Clone, Copy, Default)]
pub struct JsonRecord(Entry);

impl JsonRecord {
    pub const fn parsed(&self) -> Option<&Record<Value>> {
        if let Entry::Parsed(ref record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

impl From<Record<Value>> for JsonRecord {
    fn from(value: Record<Value>) -> Self {
        Self(Entry::Parsed(value))
    }
}

impl Slot<Value> for JsonRecord {
    fn parsed_mut(&mut self) -> Option<&mut Record<Value>> {
        if let Entry::Parsed(ref mut record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Entry {
    #[default]
    Empty,
    Parsed(Record<Value>),
    Key(Key),
    Part(Part),
}

/// A numeric replacer entry may name an inherited virtual string index
/// even when the name itself is absent from the string store.
#[derive(Clone, Copy)]
enum Key {
    Name(StringId),
    Number(f64),
}

impl Key {
    fn number<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        n: f64,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let text = Text::new(Value::Number(n))?.ok_or(Fault::InvalidState)?;
        Ok(
            match heap.find(host, budget, text.units(heap.strings()?)?)? {
                Some(id) => Self::Name(id),
                None => Self::Number(n),
            },
        )
    }

    fn same(self, other: Self) -> bool {
        match (self, other) {
            (Self::Name(a), Self::Name(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => {
                Value::Number(a).same_value_zero(Value::Number(b))
            }
            _ => false,
        }
    }

    async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Name(id) => get(host, budget, heap, object, id),
            Self::Number(n) => {
                let text = Text::new(Value::Number(n))?.ok_or(Fault::InvalidState)?;
                let len = text.units(heap.strings()?)?.len();
                heap.reserve(host, budget, 1, len).await?;
                let mut batch = heap.batch();
                let id = text.intern(host, budget, &mut batch)?;
                get(host, budget, &batch, object, id)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Scalar {
    Null,
    Boolean(bool),
    Number(f64),
    String(StringId),
    Raw(StringId),
}

impl Scalar {
    fn write<'a, E>(
        self,
        string: impl Fn(StringId) -> Result<&'a [u16], Fault<E>>,
        mut put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let decimal;
        let bytes: &[u8] = match self {
            Self::Null => b"null",
            Self::Boolean(true) => b"true",
            Self::Boolean(false) => b"false",
            Self::Number(number) => {
                decimal = number::decimal(number).map_err(|_| Fault::InvalidState)?;
                decimal.as_bytes()
            }
            Self::String(id) => return json::quote(string(id)?, put),
            Self::Raw(id) => {
                for &unit in string(id)? {
                    put(unit)?;
                }
                return Ok(());
            }
        };
        for &byte in bytes {
            put(u16::from(byte))?;
        }
        Ok(())
    }
}

enum Item {
    Scalar(Scalar),
    Object(ObjectId),
    Omit,
    TypeError,
}

#[derive(Clone, Copy)]
struct Part {
    depth: usize,
    key: Option<Key>,
    comma: bool,
    content: Content,
}

impl Part {
    fn write<'a, E>(
        self,
        gap: &[u16],
        string: impl Fn(StringId) -> Result<&'a [u16], Fault<E>>,
        mut put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        if self.comma {
            put(u16::from(b','))?;
        }
        let separate = if let Content::Close { populated, .. } = self.content {
            populated
        } else {
            self.depth != 0
        };
        if separate && !gap.is_empty() {
            put(u16::from(b'\n'))?;
            for _ in 0..self.depth {
                for &unit in gap {
                    put(unit)?;
                }
            }
        }
        if let Some(key) = self.key {
            match key {
                Key::Name(id) => json::quote(string(id)?, &mut put)?,
                Key::Number(n) => {
                    put(u16::from(b'"'))?;
                    Scalar::Number(n).write(&string, &mut put)?;
                    put(u16::from(b'"'))?;
                }
            }
            put(u16::from(b':'))?;
            if !gap.is_empty() {
                put(u16::from(b' '))?;
            }
        }
        match self.content {
            Content::Scalar(value) => value.write(string, put),
            Content::Open(frame) => put(u16::from(if frame.array() { b'[' } else { b'{' })),
            Content::Close { array, .. } => put(u16::from(if array { b']' } else { b'}' })),
        }
    }
}

#[derive(Clone, Copy)]
enum Content {
    Scalar(Scalar),
    Open(Frame),
    Close { array: bool, populated: bool },
}

#[derive(Clone, Copy)]
struct Frame {
    parent: Option<usize>,
    object: ObjectId,
    cursor: Cursor,
    populated: bool,
}

impl Frame {
    const fn array(&self) -> bool {
        matches!(self.cursor, Cursor::Array { .. })
    }
}

#[derive(Clone, Copy)]
enum Cursor {
    Array { next: u32, end: u32 },
    Keys(OwnKeys),
    List(usize),
}

/// The replacer's ordered property list, followed by one part for each
/// emitted value or closing delimiter. Opening records double as the stack.
struct Plan<H: JsonHost> {
    buffer: Option<H::JsonBuffer>,
    used: usize,
    list: Option<usize>,
}

impl<H: JsonHost> Plan<H> {
    const fn new() -> Self {
        Self {
            buffer: None,
            used: 0,
            list: None,
        }
    }

    fn records(&self) -> Result<&[JsonRecord], Fault<H::Error>> {
        let records: &[JsonRecord] = self.buffer.as_ref().map_or(&[], AsRef::as_ref);
        records.get(..self.used).ok_or(Fault::Capacity)
    }

    fn parts(&self) -> Result<&[JsonRecord], Fault<H::Error>> {
        self.records()?
            .get(self.list.unwrap_or_default()..)
            .ok_or(Fault::InvalidState)
    }

    fn frame(&self, position: usize) -> Result<(usize, Frame), Fault<H::Error>> {
        let Entry::Part(Part {
            depth,
            content: Content::Open(frame),
            ..
        }) = self.records()?.get(position).ok_or(Fault::InvalidState)?.0
        else {
            return Err(Fault::InvalidState);
        };
        if frame.parent.is_some_and(|parent| parent >= position) {
            return Err(Fault::InvalidState);
        }
        Ok((depth, frame))
    }

    fn update(&mut self, position: usize, frame: Frame) -> Result<(), Fault<H::Error>> {
        let record = self
            .buffer
            .as_mut()
            .and_then(|buffer| buffer.as_mut().get_mut(position))
            .ok_or(Fault::Capacity)?;
        let Entry::Part(part) = &mut record.0 else {
            return Err(Fault::InvalidState);
        };
        part.content = Content::Open(frame);
        Ok(())
    }

    async fn push(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        entry: Entry,
    ) -> Result<(), Fault<H::Error>> {
        memory.charge(host, Resource::Fuel, 1)?;
        let next = self.used.checked_add(1).ok_or(Fault::Overflow)?;
        let capacity = self.buffer.as_ref().map_or(0, |b| b.as_ref().len());
        if capacity < next {
            let count = memory.growth::<JsonRecord, _>(capacity, next, usize::MAX)?;
            let mut fresh = memory
                .extend_storage(host, count, || host.json_buffer(count))
                .await?;
            let old = self.records()?;
            let prefix = fresh.as_mut().get_mut(..old.len()).ok_or(Fault::Capacity)?;
            for (dst, src) in prefix.iter_mut().zip(old) {
                memory.charge(host, Resource::Fuel, 1)?;
                *dst = *src;
            }
            self.buffer = Some(fresh);
            memory.shrink(
                capacity
                    .checked_mul(size_of::<JsonRecord>())
                    .ok_or(Fault::Overflow)?,
            )?;
        }
        let slot = self
            .buffer
            .as_mut()
            .and_then(|buffer| buffer.as_mut().get_mut(self.used))
            .ok_or(Fault::Capacity)?;
        *slot = JsonRecord(entry);
        self.used = next;
        Ok(())
    }

    async fn replacer(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        replacer: Value,
    ) -> Result<(), Fault<H::Error>> {
        let Value::Object(array) = replacer else {
            return Ok(());
        };
        let kind = heap.kind(array)?;
        if kind.is_callable() {
            // TODO(anp) A callable replacer needs resumable guest calls.
            return Err(Fault::Unsupported);
        }
        let ObjectKind::Array { length, .. } = kind else {
            return Ok(());
        };
        for index in 0..length {
            memory.charge(host, Resource::Fuel, 1)?;
            let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
            let value = element(host, memory, heap, array, index)
                .await?
                .unwrap_or(Value::Undefined);
            let key = match value {
                Value::String(key) => Key::Name(key),
                Value::Number(n) => Key::number(host, memory, heap, n)?,
                Value::Object(id)
                    if matches!(
                        heap.kind(id)?,
                        ObjectKind::Number(_) | ObjectKind::String(_)
                    ) =>
                {
                    return Err(Fault::Unsupported);
                }
                Value::Undefined
                | Value::Null
                | Value::Boolean(_)
                | Value::Object(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => continue,
            };
            let mut found = false;
            for slot in self.records()? {
                memory.charge(host, Resource::Fuel, 1)?;
                if matches!(slot.0, Entry::Key(existing) if existing.same(key)) {
                    found = true;
                    break;
                }
            }
            if !found {
                self.push(host, memory, Entry::Key(key)).await?;
            }
        }
        self.list = Some(self.used);
        Ok(())
    }

    fn open(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        parent: Option<usize>,
        object: ObjectId,
    ) -> Result<Option<Frame>, Fault<H::Error>> {
        let mut ancestor = parent;
        while let Some(position) = ancestor {
            budget.charge(host, Resource::Fuel, 1)?;
            let (_, frame) = self.frame(position)?;
            if frame.object == object {
                return Ok(None);
            }
            ancestor = frame.parent;
        }
        let cursor = if let ObjectKind::Array { length, .. } = heap.kind(object)? {
            Cursor::Array {
                next: 0,
                end: length,
            }
        } else if self.list.is_some() {
            Cursor::List(0)
        } else {
            Cursor::Keys(heap.own_keys(host, budget, object)?)
        };
        Ok(Some(Frame {
            parent,
            object,
            cursor,
            populated: false,
        }))
    }

    async fn next(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        position: usize,
    ) -> Result<Option<(Option<Key>, Value)>, Fault<H::Error>> {
        let (_, mut frame) = self.frame(position)?;
        let object = frame.object;
        let key = match &mut frame.cursor {
            Cursor::Array { next, end } => {
                if next == end {
                    return Ok(None);
                }
                let index = usize::try_from(*next).map_err(|_| Fault::Overflow)?;
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                self.update(position, frame)?;
                return Ok(Some((
                    None,
                    element(host, budget, heap, object, index)
                        .await?
                        .unwrap_or(Value::Undefined),
                )));
            }
            Cursor::List(next) => {
                if self.list == Some(*next) {
                    return Ok(None);
                }
                let Entry::Key(key) = self.records()?.get(*next).ok_or(Fault::InvalidState)?.0
                else {
                    return Err(Fault::InvalidState);
                };
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                key
            }
            Cursor::Keys(keys) => loop {
                budget.charge(host, Resource::Fuel, 1)?;
                let Some(key) = keys.next(host, budget, heap)? else {
                    return Ok(None);
                };
                if let PropertyKey::String(id) = key
                    && heap
                        .own(host, budget, object, key)?
                        .is_some_and(|d| d.enumerable)
                {
                    break Key::Name(id);
                }
            },
        };
        self.update(position, frame)?;
        let value = key.read(host, budget, heap, object).await?;
        Ok(Some((Some(key), value)))
    }

    async fn visit(
        &mut self,
        host: &H,
        memory: &mut Reservation<'_>,
        heap: &mut Heap<H>,
        root: Value,
    ) -> Result<Option<BuiltinStep>, Fault<H::Error>> {
        let mut parent = None;
        loop {
            memory.charge(host, Resource::Fuel, 1)?;
            let (key, value) = if let Some(index) = parent {
                let Some(member) = self.next(host, memory, heap, index).await? else {
                    let (depth, frame) = self.frame(index)?;
                    let close = Part {
                        depth,
                        key: None,
                        comma: false,
                        content: Content::Close {
                            array: frame.array(),
                            populated: frame.populated,
                        },
                    };
                    self.push(host, memory, Entry::Part(close)).await?;
                    parent = frame.parent;
                    if parent.is_none() {
                        break;
                    }
                    continue;
                };
                member
            } else {
                (None, root)
            };
            let content = match classify(host, memory, heap, value)? {
                Item::Omit if parent.is_none() => {
                    return Ok(Some(BuiltinStep::Return(Value::Undefined)));
                }
                Item::Omit if key.is_some() => continue,
                Item::Omit => Content::Scalar(Scalar::Null),
                Item::Scalar(scalar) => Content::Scalar(scalar),
                Item::TypeError => return Ok(Some(BuiltinStep::Error(ErrorKind::Type))),
                Item::Object(id) => {
                    let Some(frame) = self.open(host, memory, heap, parent, id)? else {
                        return Ok(Some(BuiltinStep::Error(ErrorKind::Type)));
                    };
                    Content::Open(frame)
                }
            };
            let (depth, comma) = if let Some(index) = parent {
                let (depth, mut frame) = self.frame(index)?;
                let comma = frame.populated;
                frame.populated = true;
                self.update(index, frame)?;
                (depth.checked_add(1).ok_or(Fault::Overflow)?, comma)
            } else {
                (0, false)
            };
            let part = Part {
                depth,
                key,
                comma,
                content,
            };
            if matches!(content, Content::Open(_)) {
                parent = Some(self.used);
            }
            self.push(host, memory, Entry::Part(part)).await?;
            if parent.is_none() {
                break;
            }
        }
        Ok(None)
    }
}

pub async fn stringify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: JsonHost,
{
    let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
    let mut plan = Plan::<H>::new();
    plan.replacer(host, &mut memory, heap, call.arg(1)).await?;
    let mut padding = [0; 10];
    let gap = indent(heap, call.arg(2), &mut padding)?;
    if let Some(outcome) = plan.visit(host, &mut memory, heap, call.arg(0)).await? {
        return Ok(outcome);
    }
    let len = render(
        host,
        &mut memory,
        plan.parts()?,
        gap,
        |id| heap.string(id),
        None,
    )?;
    heap.reserve(host, &mut memory, 1, len).await?;
    let result = heap.create_string(host, &mut memory, len, |strings, output, budget| {
        render(
            host,
            budget,
            plan.parts()?,
            gap,
            |id| strings.get(id).ok_or(Fault::InvalidState),
            Some(output),
        )
    })?;
    Ok(BuiltinStep::Return(Value::String(result)))
}

/// The maximum indentation width of ten code units is specified by ECMA-262.
fn indent<'a, H>(
    heap: &Heap<H>,
    value: Value,
    padding: &'a mut [u16; 10],
) -> Result<&'a [u16], Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match value {
        Value::String(id) => {
            let units = heap.string(id)?;
            for (dest, source) in padding.iter_mut().zip(units) {
                *dest = *source;
            }
            units.len().min(padding.len())
        }
        Value::Number(n) => {
            padding.fill(u16::from(b' '));
            usize::try_from(binary::to_integer_saturating(n).clamp(0, 10))
                .map_err(|_| Fault::Overflow)?
        }
        Value::Object(id)
            if matches!(
                heap.kind(id)?,
                ObjectKind::Number(_) | ObjectKind::String(_)
            ) =>
        {
            return Err(Fault::Unsupported);
        }
        Value::Object(_)
        | Value::Symbol(_)
        | Value::BigInt(_)
        | Value::Null
        | Value::Boolean(_)
        | Value::Undefined => 0,
    };
    padding.get(..length).ok_or(Fault::InvalidState)
}

fn render<'a, H>(
    host: &H,
    budget: &mut Budget,
    parts: &[JsonRecord],
    gap: &[u16],
    string: impl Fn(StringId) -> Result<&'a [u16], Fault<H::Error>>,
    mut output: Option<&mut [u16]>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut written = 0usize;
    let mut put = |unit| {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(ref mut output) = output {
            *output.get_mut(written).ok_or(Fault::Capacity)? = unit;
        }
        written = written.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    };
    for record in parts {
        let Entry::Part(part) = record.0 else {
            return Err(Fault::InvalidState);
        };
        part.write(gap, &string, &mut put)?;
    }
    Ok(written)
}

fn classify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Item, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let scalar = match value {
        Value::Undefined | Value::Symbol(_) => return Ok(Item::Omit),
        Value::Boolean(boolean) => Scalar::Boolean(boolean),
        Value::Number(number) if number.is_finite() => Scalar::Number(number),
        Value::Null | Value::Number(_) => Scalar::Null,
        Value::String(id) => Scalar::String(id),
        Value::BigInt(_) => {
            check_hook(
                host,
                budget,
                heap,
                heap.intrinsic(Intrinsic::BigIntPrototype)?,
            )?;
            return Ok(Item::TypeError);
        }
        Value::Object(object) => {
            check_hook(host, budget, heap, object)?;
            let kind = heap.kind(object)?;
            if kind.is_callable() {
                return Ok(Item::Omit);
            }
            if let ObjectKind::Boolean(boolean) = kind {
                Scalar::Boolean(boolean)
            } else if matches!(kind, ObjectKind::BigInt(_)) {
                return Ok(Item::TypeError);
            } else if matches!(kind, ObjectKind::RawJson) {
                let key = heap
                    .find(host, budget, &(*b"rawJSON").map(u16::from))?
                    .ok_or(Fault::InvalidState)?;
                let Value::String(text) = get(host, budget, heap, object, key)? else {
                    return Err(Fault::InvalidState);
                };
                Scalar::Raw(text)
            } else if matches!(kind, ObjectKind::Number(_) | ObjectKind::String(_)) {
                // TODO(anp) Resume ToPrimitive on wrappers with user-defined hooks.
                return Err(Fault::Unsupported);
            } else {
                return Ok(Item::Object(object));
            }
        }
    };
    Ok(Item::Scalar(scalar))
}

fn check_hook<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    // TODO(anp) Schedule a callable toJSON before invoking a replacer.
    if let Some(key) = heap.find(host, budget, &(*b"toJSON").map(u16::from))?
        && let Value::Object(method) = get(host, budget, heap, object, key)?
        && heap.kind(method)?.is_callable()
    {
        return Err(Fault::Unsupported);
    }
    Ok(())
}

fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: StringId,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    match access::get(host, budget, heap, object, PropertyKey::String(key))? {
        access::Get::Value(value) => Ok(value),
        // TODO(anp) Execute the getter with the original receiver via the VM.
        access::Get::Getter(_) => Err(Fault::Unsupported),
    }
}
