//! Typed scratch records shared by JSON parsing and serialization.

#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::future::Future;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;

use access::Get;
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind, OwnKeys};
use json::{Record, Slot};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, StringId, Value};

/// Storage for JSON parse and serialization records, live only for the duration of the call.
pub trait JsonHost: HeapHost {
    type JsonBuffer: AsRef<[JsonRecord]> + AsMut<[JsonRecord]>;

    fn json_buffer(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::JsonBuffer, Self::Error>>;
}

/// Own the scratch reservation across guest calls. Create one per top-level
/// evaluation, before the frame stack borrows the budget.
pub struct WorkScope<'a, H: JsonHost> {
    budget: &'a mut Budget,
    work: Work<H>,
}

impl<'a, H: JsonHost> WorkScope<'a, H> {
    pub const fn new(budget: &'a mut Budget) -> Self {
        Self {
            budget,
            work: Work {
                buffer: None,
                capacity: 0,
                used: 0,
                callbacks: true,
            },
        }
    }

    /// A direct embedder call cannot transfer control to the guest VM.
    pub const fn direct(budget: &'a mut Budget) -> Self {
        let mut scope = Self::new(budget);
        scope.work.callbacks = false;
        scope
    }

    pub const fn split(&mut self) -> (&mut Budget, &mut Work<H>) {
        (self.budget, &mut self.work)
    }
}

impl<H: JsonHost> Drop for WorkScope<'_, H> {
    fn drop(&mut self) {
        // Failed releases latch an invalid-state fault in the budget.
        let _refund = self.work.truncate::<Infallible>(self.budget, 0);
    }
}

/// JSON calls share a flat buffer. Each suspended call retains a disjoint
/// prefix. Nested invocations start at the end of the active prefix.
pub struct Work<H: JsonHost> {
    buffer: Option<H::JsonBuffer>,
    capacity: usize,
    used: usize,
    callbacks: bool,
}

impl<H: JsonHost> Work<H> {
    pub const fn callbacks(&self) -> bool {
        self.callbacks
    }

    pub const fn end(&self) -> usize {
        self.used
    }

    pub const fn guard<'a>(
        &'a mut self,
        budget: &'a mut Budget,
        base: usize,
    ) -> Result<Guard<'a, H>, Fault<H::Error>> {
        if base > self.used {
            return Err(Fault::InvalidState);
        }
        Ok(Guard {
            budget,
            work: self,
            base,
        })
    }

    pub fn records(&self, range: Range<usize>) -> Result<&[JsonRecord], Fault<H::Error>> {
        let records: &[JsonRecord] = self.buffer.as_ref().map_or(&[], AsRef::as_ref);
        if records.len() != self.capacity || self.used > self.capacity {
            return Err(Fault::Capacity);
        }
        if range.end > self.used {
            return Err(Fault::InvalidState);
        }
        records.get(range).ok_or(Fault::InvalidState)
    }

    pub fn records_mut(
        &mut self,
        host: &H,
        budget: &mut Budget,
        range: Range<usize>,
    ) -> Result<&mut [JsonRecord], Fault<H::Error>> {
        let records = self.buffer.as_mut().ok_or(Fault::Capacity)?.as_mut();
        budget.check(host)?;
        if records.len() != self.capacity || self.used > self.capacity {
            return Err(Fault::Capacity);
        }
        if range.end > self.used {
            return Err(Fault::InvalidState);
        }
        records.get_mut(range).ok_or(Fault::InvalidState)
    }

    pub fn read(&self, position: usize) -> Result<Entry, Fault<H::Error>> {
        Ok(self
            .records(0..self.used)?
            .get(position)
            .ok_or(Fault::InvalidState)?
            .0)
    }

    pub fn set(
        &mut self,
        host: &H,
        budget: &mut Budget,
        position: usize,
        entry: Entry,
    ) -> Result<(), Fault<H::Error>> {
        let records = self.records_mut(host, budget, 0..self.used)?;
        *records.get_mut(position).ok_or(Fault::InvalidState)? = JsonRecord(entry);
        Ok(())
    }

    /// Make space for a contiguous parse, which initializes every slot
    /// before it is read. Both buffers remain charged while copying.
    pub async fn extend(
        &mut self,
        host: &H,
        budget: &mut Budget,
        count: usize,
    ) -> Result<Range<usize>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let base = self.used;
        let end = base.checked_add(count).ok_or(Fault::Overflow)?;
        if end > self.capacity {
            let capacity = budget.growth::<JsonRecord, _>(self.capacity, end, usize::MAX)?;
            let old_bytes = self
                .capacity
                .checked_mul(size_of::<JsonRecord>())
                .ok_or(Fault::Overflow)?;
            let (mut buffer, mut memory) =
                pin!(budget.storage(host, capacity, || host.json_buffer(capacity))).await?;
            let old = self.records(0..base)?;
            let view = buffer.as_mut();
            memory.check(host)?;
            if view.len() != capacity {
                return Err(Fault::Capacity);
            }
            let prefix = view.get_mut(..old.len()).ok_or(Fault::Capacity)?;
            for (dst, src) in prefix.iter_mut().zip(old) {
                memory.charge(host, Resource::Fuel, 1)?;
                *dst = *src;
            }
            memory.check(host)?;
            memory.release(Resource::MemoryBytes, old_bytes)?;
            memory.keep();
            self.buffer = Some(buffer);
            self.capacity = capacity;
        }
        budget.check(host)?;
        self.used = end;
        Ok(base..end)
    }

    pub async fn push(
        &mut self,
        host: &H,
        budget: &mut Budget,
        entry: Entry,
    ) -> Result<usize, Fault<H::Error>> {
        let position = pin!(self.extend(host, budget, 1)).await?.start;
        self.set(host, budget, position, entry)?;
        Ok(position)
    }

    /// Capture enumerable names before guest code can alter the object.
    pub async fn names(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<Range<usize>, Fault<H::Error>> {
        let base = self.used;
        // A revived string wrapper can have virtual indexed properties.
        if let ObjectKind::String(text) = heap.kind(object)? {
            let slots = heap
                .string(text)?
                .len()
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let units = slots.checked_mul(10).ok_or(Fault::Overflow)?;
            pin!(heap.reserve(host, budget, slots, units)).await?;
        }
        let mut batch = heap.batch();
        let mut keys = batch.own_keys(host, budget, object)?;
        while let Some(key) = keys.next(host, budget, &mut batch)? {
            if let PropertyKey::String(name) = key
                && batch
                    .own(host, budget, object, key)?
                    .is_some_and(|p| p.enumerable)
            {
                pin!(self.push(host, budget, Entry::Key(Key::Name(name)))).await?;
            }
        }
        budget.check(host)?;
        batch.commit();
        Ok(base..self.used)
    }

    pub fn truncate<E>(&mut self, budget: &mut Budget, end: usize) -> Result<(), Fault<E>> {
        if end > self.used {
            return Err(Fault::InvalidState);
        }
        self.used = end;
        if end == 0 {
            let bytes = self
                .capacity
                .checked_mul(size_of::<JsonRecord>())
                .ok_or(Fault::Overflow)?;
            self.buffer = None;
            self.capacity = 0;
            budget.release(Resource::MemoryBytes, bytes)?;
        }
        Ok(())
    }
}

/// Roll back one call's records on completion, refusal or future drop.
pub struct Guard<'a, H: JsonHost> {
    budget: &'a mut Budget,
    work: &'a mut Work<H>,
    base: usize,
}

impl<H: JsonHost> Guard<'_, H> {
    pub const fn split(&mut self) -> (&mut Budget, &mut Work<H>) {
        (self.budget, self.work)
    }

    /// Guest execution owns the active records until the continuation resumes.
    pub fn suspend(mut self) {
        self.base = self.work.end();
    }
}

impl<H: JsonHost> Drop for Guard<'_, H> {
    fn drop(&mut self) {
        let _refund = self.work.truncate::<Infallible>(self.budget, self.base);
    }
}

/// Opaque scratch, overwritten before use.
#[derive(Clone, Copy, Default)]
pub struct JsonRecord(Entry);

impl JsonRecord {
    pub const fn entry(&self) -> Entry {
        self.0
    }

    pub const fn parsed(&self) -> Option<&Record<Original>> {
        if let Entry::Parsed(ref record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

impl From<Record<Original>> for JsonRecord {
    fn from(value: Record<Original>) -> Self {
        Self(Entry::Parsed(value))
    }
}

impl Slot<Original> for JsonRecord {
    fn parsed_mut(&mut self) -> Option<&mut Record<Original>> {
        if let Entry::Parsed(ref mut record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default)]
pub enum Entry {
    #[default]
    Empty,
    Parsed(Record<Original>),
    Key(Key),
    Part(Part),
    Visit(Visit),
}

/// Children link back through their siblings in reverse source order.
/// The first matching name is the last occurrence of a duplicate.
#[derive(Clone, Copy, Default)]
pub struct Original {
    pub initial: Value,
    pub name: Option<StringId>,
    pub last: Option<NonZeroUsize>,
    pub previous: Option<NonZeroUsize>,
}

#[derive(Clone, Copy)]
pub struct Visit {
    pub holder: ObjectId,
    pub name: StringId,
    pub value: Value,
    pub original: Option<usize>,
    pub parent: Option<usize>,
    pub children: Children,
}

#[derive(Clone, Copy)]
pub enum Children {
    None,
    Array { next: u32, end: u32 },
    Names { next: usize, end: usize },
}

/// A numeric replacer entry may name an inherited virtual string index
/// even when the name itself is absent from the string store.
#[derive(Clone, Copy)]
pub enum Key {
    Name(StringId),
    Number(f64),
}

impl Key {
    pub fn number<H>(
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

    /// A later replacer entry may intern the spelling of an earlier number.
    pub fn same<H>(self, other: Self, heap: &Heap<H>) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match (self, other) {
            (Self::Name(a), Self::Name(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => {
                Value::Number(a).same_value_zero(Value::Number(b))
            }
            (Self::Name(id), Self::Number(n)) | (Self::Number(n), Self::Name(id)) => {
                let text = Text::new(Value::Number(n))?.ok_or(Fault::InvalidState)?;
                heap.string(id)? == text.units(heap.strings()?)?
            }
        })
    }

    pub fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
    ) -> Result<Get, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Name(id) => access::get(host, budget, heap, object, PropertyKey::String(id)),
            Self::Number(n) => {
                let text = Text::new(Value::Number(n))?.ok_or(Fault::InvalidState)?;
                access::named(host, budget, heap, object, text.units(heap.strings()?)?)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Scalar {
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

#[derive(Clone, Copy)]
pub struct Part {
    pub depth: usize,
    pub key: Option<Key>,
    pub comma: bool,
    pub content: Content,
}

impl Part {
    pub fn write<'a, E>(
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
pub enum Content {
    Scalar(Scalar),
    Open(Frame),
    Close { array: bool, populated: bool },
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub parent: Option<usize>,
    pub object: ObjectId,
    pub cursor: Cursor,
    pub populated: bool,
}

impl Frame {
    pub const fn array(&self) -> bool {
        matches!(self.cursor, Cursor::Array { .. })
    }
}

#[derive(Clone, Copy)]
pub enum Cursor {
    Array { next: u32, end: u32 },
    Keys(OwnKeys),
    List(usize),
}

/// Both JSON algorithms use the original Object prototype and a fresh
/// wrapper with one empty-name property. The caller reserves three slots.
pub fn holder<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
) -> Result<(ObjectId, StringId), Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(intrinsic::Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    let key = heap.intern_str(host, budget, "")?;
    if !heap.define(
        host,
        budget,
        object,
        PropertyKey::String(key),
        property::Descriptor::data(value).into(),
    )? {
        return Err(Fault::InvalidState);
    }
    Ok((object, key))
}
