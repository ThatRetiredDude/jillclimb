//! Typed scratch records shared by JSON parsing and serialization.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;

use jillclimb_bigint::BigInt;
use jillclimb_bigint_store::View;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_heap_storage::Storage;
use jillclimb_json::{Record, Slot};
use jillclimb_json_output::{Part, Walk};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

pub use jillclimb_json::JsonQuoting;
pub use jillclimb_json_output::{Children, Key};

/// Storage for JSON parse and serialization records, live only for the duration of the call.
pub trait JsonHost: HeapHost {
    type JsonBuffer: AsRef<[JsonRecord]> + AsMut<[JsonRecord]> + Send + Sync;

    /// Maximum open JSON containers. Exceeding this language limit
    /// raises a guest range error independently of memory and fuel.
    fn max_json_depth(&self) -> usize {
        usize::MAX
    }

    /// Opt in to pre-2019 quoting only for a legacy JavaScript host.
    fn json_quoting(&self) -> JsonQuoting {
        JsonQuoting::Standard
    }

    fn json_buffer(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::JsonBuffer, Self::Error>> + Send;
}

/// Host and optional read-only integer table for the current step. A
/// suspended callback never retains table borrows across guest execution.
pub struct Context<'a, H> {
    host: &'a H,
    integers: Option<View<'a>>,
}

impl<'a, H: JsonHost> Context<'a, H> {
    pub const fn new(host: &'a H, integers: View<'a>) -> Self {
        Self {
            host,
            integers: Some(integers),
        }
    }

    pub const fn host(&self) -> &'a H {
        self.host
    }

    /// Resolve the primitive that cannot be spelled inline.
    pub fn integer(&self, value: Value) -> Result<Option<BigInt<'a>>, Fault<H::Error>> {
        if let Value::BigInt(id) = value
            && id.index() != 0
        {
            let table = self.integers.as_ref().ok_or(Fault::Unsupported)?;
            Ok(Some(table.get(id)?))
        } else {
            Ok(None)
        }
    }

    /// Supply the one primitive spelling that requires realm storage.
    /// Short values including 0n continue to use inline spellings.
    pub async fn spelling(
        &self,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Value, Fault<H::Error>> {
        if let Some(integer) = self.integer(value)? {
            let text = pin!(jillclimb_bigint_format::format(
                self.host, budget, heap, integer, 10
            ))
            .await?;
            Ok(Value::String(text))
        } else {
            Ok(value)
        }
    }
}

impl<'a, H> From<&'a H> for Context<'a, H> {
    fn from(host: &'a H) -> Self {
        Self {
            host,
            integers: None,
        }
    }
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
                buffer: Storage::empty(),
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
    buffer: Storage<H::JsonBuffer>,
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
        let records = self
            .buffer
            .read()?
            .get(..self.used)
            .ok_or(Fault::Capacity)?;
        records.get(range).ok_or(Fault::InvalidState)
    }

    pub fn records_mut(
        &mut self,
        host: &H,
        budget: &mut Budget,
        range: Range<usize>,
    ) -> Result<&mut [JsonRecord], Fault<H::Error>> {
        let records = Self::write(host, budget, &mut self.buffer)?
            .get_mut(..self.used)
            .ok_or(Fault::Capacity)?;
        records.get_mut(range).ok_or(Fault::InvalidState)
    }

    fn write<'a>(
        host: &H,
        budget: &mut Budget,
        buffer: &'a mut Storage<H::JsonBuffer>,
    ) -> Result<&'a mut [JsonRecord], Fault<H::Error>> {
        if buffer.capacity() == 0 {
            return Err(Fault::Capacity);
        }
        // Cancellation during AsMut takes precedence over a changed extent.
        let records = buffer.write();
        budget.check(host)?;
        records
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
        budget.charge_fuel(host, 1).await?;
        let base = self.used;
        let end = base.checked_add(count).ok_or(Fault::Overflow)?;
        let previous = self.buffer.capacity();
        if end > previous {
            let capacity = budget.growth::<JsonRecord, _>(previous, end, usize::MAX)?;
            let old_bytes = previous
                .checked_mul(size_of::<JsonRecord>())
                .ok_or(Fault::Overflow)?;
            let (buffer, mut memory) =
                pin!(budget.storage(host, capacity, || host.json_buffer(capacity))).await?;
            let mut buffer = Storage::accepted(buffer, capacity);
            let old = self.records(0..base)?;
            let view = Self::write(host, &mut memory, &mut buffer)?;
            let prefix = view.get_mut(..old.len()).ok_or(Fault::Capacity)?;
            for (dst, src) in prefix.iter_mut().zip(old) {
                memory.charge_fuel(host, 1).await?;
                *dst = *src;
            }
            memory.check(host)?;
            memory.release(Resource::MemoryBytes, old_bytes)?;
            memory.keep();
            self.buffer = buffer;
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
        while let Some(key) = keys.next_funded(host, budget, &mut batch).await? {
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

    /// Stage the continuation before publishing a name or wrapper.
    pub async fn save_walk(
        &mut self,
        host: &H,
        budget: &mut Budget,
        walk: &Walk,
    ) -> Result<(), Fault<H::Error>> {
        if !self.callbacks() {
            return Err(Fault::Unsupported);
        }
        pin!(self.push(host, budget, Entry::Walk(*walk))).await?;
        Ok(())
    }

    /// Recover a suspended serializer without releasing its allocation
    /// while the enclosing call is still active.
    pub fn pop_walk(&mut self) -> Result<Walk, Fault<H::Error>> {
        let end = self.used.checked_sub(1).ok_or(Fault::InvalidState)?;
        let Entry::Walk(walk) = self.read(end)? else {
            return Err(Fault::InvalidState);
        };
        let parts = walk.options.list.unwrap_or(walk.options.base);
        if parts < walk.options.base
            || parts > end
            || walk
                .parent
                .is_some_and(|parent| parent < parts || parent >= end)
        {
            return Err(Fault::InvalidState);
        }
        self.used = end;
        Ok(walk)
    }

    pub fn truncate<E>(&mut self, budget: &mut Budget, end: usize) -> Result<(), Fault<E>> {
        if end > self.used {
            return Err(Fault::InvalidState);
        }
        self.used = end;
        if end == 0 {
            let bytes = self
                .buffer
                .capacity()
                .checked_mul(size_of::<JsonRecord>())
                .ok_or(Fault::Overflow)?;
            self.buffer = Storage::empty();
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
    Walk(Walk),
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
    pub depth: usize,
    pub holder: ObjectId,
    pub name: StringId,
    pub value: Value,
    pub original: Option<usize>,
    pub parent: Option<usize>,
    pub children: Children,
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
    let prototype = heap.intrinsic(jillclimb_intrinsic::Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    let key = heap.intern_str(host, budget, "")?;
    if !heap.define(
        host,
        budget,
        object,
        PropertyKey::String(key),
        jillclimb_property::Descriptor::data(value).into(),
    )? {
        return Err(Fault::InvalidState);
    }
    Ok((object, key))
}
