//! Typed scratch records shared by JSON parsing and serialization.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::num::{NonZeroU64, NonZeroUsize};
use core::ops::{Deref, DerefMut, Range};
use core::pin::pin;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use climb_identity::{Identity, Issuer, Stamp};
use jillclimb_bigint::BigInt;
use jillclimb_bigint_store::{BigIntHost, BigInts, BoundView, PendingIntegers};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_heap_storage::Storage;
use jillclimb_json::{Record, Slot};
use jillclimb_json_output::{Content, FrameIndex, ListedName, Member, Options, Part, Walk};
use jillclimb_policy::{Account, Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

pub use jillclimb_json_output::{Children, Key};

static CALLBACKS: Issuer = Issuer::new();

/// Storage for JSON parse and serialization records, live only for the duration of the call.
pub trait JsonHost: HeapHost {
    type JsonBuffer: AsRef<[JsonRecord]> + AsMut<[JsonRecord]> + Send + Sync;

    /// Maximum open JSON containers. Exceeding this language limit
    /// raises a guest range error independently of memory and fuel.
    fn max_json_depth(&self) -> usize {
        usize::MAX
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
    integers: Option<(Account, BoundView<'a>)>,
}

impl<'a, H: JsonHost> Context<'a, H> {
    /// Keep the payer with the sampled limbs. A bare view resolves IDs
    /// by position and another table may assign them different values.
    pub fn new<B>(
        host: &'a H,
        budget: &mut Budget,
        integers: &'a mut BigInts<B>,
    ) -> Result<Self, Fault<B::Error>>
    where
        B: BigIntHost,
    {
        integers.check_account(budget)?;
        let payer = budget.account().ok_or(Fault::Overflow)?;
        Ok(Self {
            host,
            integers: Some((payer, integers.bound_view()?)),
        })
    }

    pub fn check_payer(&self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        if let Some((payer, _)) = &self.integers {
            payer.check(budget)?;
        }
        Ok(())
    }

    fn table(&self) -> Option<PendingIntegers<()>> {
        self.integers.as_ref().map(|(_, table)| table.suspend(()))
    }

    fn check_owner(&self, heap: &Heap<H>, owner: Owner) -> Result<(), Fault<H::Error>> {
        self.check_table(owner.enter(heap)?)
    }

    fn check_table(&self, pending: Option<PendingIntegers<()>>) -> Result<(), Fault<H::Error>> {
        match (&self.integers, pending) {
            (None, None) => Ok(()),
            (Some((_, table)), Some(pending)) => table.enter(pending),
            (None, Some(_)) | (Some(_), None) => Err(Fault::InvalidState),
        }
    }

    pub const fn host(&self) -> &'a H {
        self.host
    }

    /// Resolve the primitive that cannot be spelled inline.
    pub fn integer(
        &self,
        budget: &Budget,
        value: Value,
    ) -> Result<Option<BigInt<'a>>, Fault<H::Error>> {
        if let Value::BigInt(id) = value
            && id.index() != 0
        {
            let (payer, table) = self.integers.as_ref().ok_or(Fault::Unsupported)?;
            payer.check(budget)?;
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
        if let Some(integer) = self.integer(budget, value)? {
            heap.check_payer(budget)?;
            let text = pin!(jillclimb_bigint_format::format(
                self.host,
                budget,
                heap,
                integer,
                jillclimb_bigint_format::Radix::DECIMAL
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
    work: Work<H, [(); 0]>,
}

impl<'a, H: JsonHost> WorkScope<'a, H> {
    pub fn new(budget: &'a mut Budget) -> Self {
        let account = budget.account();
        Self {
            budget,
            work: Work {
                buffer: Storage::empty(),
                first: Position {
                    slot: 0,
                    call: None,
                },
                used: 0,
                callbacks: true,
                top: None,
                account,
                _tail: [],
            },
        }
    }

    /// A direct embedder call cannot transfer control to the guest VM.
    pub fn direct(budget: &'a mut Budget) -> Self {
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
        let (budget, work) = self.split();
        work.top = None;
        let _refund = work.truncate::<Infallible>(budget, 0);
    }
}

type Owner = PendingGetter<Option<PendingIntegers<()>>>;

/// JSON calls share a flat buffer. Each suspended call retains a disjoint
/// prefix. Nested invocations start at the end of the active prefix.
pub struct Work<H: JsonHost, Tail: ?Sized = [()]> {
    buffer: Storage<H::JsonBuffer>,
    first: Position,
    used: usize,
    callbacks: bool,
    // Nested calls use one heap and integer table. Keep their identity
    // here rather than in each suspended VM frame.
    top: Option<(Owner, Boundary)>,
    // WorkScope holds the original account exclusively until the final
    // refund. Neither unsized borrow can replace its owner's contents.
    account: Option<Account>,
    _tail: Tail,
}

impl<H: JsonHost> Work<H> {
    pub const fn callbacks(&self) -> bool {
        self.callbacks
    }

    pub const fn end(&self) -> usize {
        self.used
    }

    const fn floor(&self) -> usize {
        match self.top {
            Some((_, top)) => top.end,
            None => 0,
        }
    }

    /// The VM reborrows the account through its stack while JSON is
    /// suspended. A shared lifetime alone cannot identify that account.
    fn check_account<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        self.account.ok_or(Fault::Overflow)?.check(budget)
    }

    pub fn begin<'a>(
        &'a mut self,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        context: &Context<'_, H>,
    ) -> Result<Guard<'a, H>, Fault<H::Error>> {
        context.check_payer(budget)?;
        self.check_account(budget)?;
        heap.check_payer(budget)?;
        if let Some((owner, _)) = self.top {
            context.check_owner(heap, owner)?;
        }
        if self.first.call.is_some() {
            return Err(Fault::InvalidState);
        }
        // Nested calls can reuse an abandoned suffix of the same allocation.
        // A parked selection keeps a fixed index across reallocations.
        // Identify its invocation independently of the allocation range.
        let number = NonZeroU64::new(Position::issue(1, None)?.slot).ok_or(Fault::Overflow)?;
        let call = Invocation(number);
        self.first.call = Some(call);
        Ok(Guard {
            call,
            integers: context.table(),
            budget,
            heap,
            base: self.used,
            work: self,
        })
    }

    /// Resolve detached replies before constructing a guard. Even dropping
    /// an unpolled resume future releases the guard's scratch and key list.
    pub fn resume<'a>(
        &'a mut self,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        callback: Callback,
        context: &Context<'_, H>,
    ) -> Result<Guard<'a, H>, Fault<H::Error>> {
        context.check_payer(budget)?;
        let (owner, top) = self.top.ok_or(Fault::InvalidState)?;
        context.check_owner(heap, owner)?;
        if self.first.call.is_some()
            || self.used != top.end
            || !callback.current.matches(&CALLBACKS, top.stamp)
        {
            return Err(Fault::InvalidState);
        }
        self.check_account(budget)?;
        heap.check_payer(budget)?;
        self.first.call = Some(top.call);
        self.top = callback.parent.map(|parent| (owner, parent));
        Ok(Guard {
            call: top.call,
            integers: context.table(),
            budget,
            heap,
            work: self,
            base: callback.base,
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

    /// A suspended prefix remains inspectable. Its caller cannot
    /// authorize edits to the suffix until the callback is claimed.
    fn readable(&self, position: usize) -> Result<Position, Fault<H::Error>> {
        let mut expected = self.first.offset(position)?;
        if expected.call.is_none()
            && let Some((_, top)) = self.top
            && position < top.end
        {
            expected.call = Some(top.call);
        }
        Ok(expected)
    }

    pub fn read(&self, position: usize) -> Result<Entry, Fault<H::Error>> {
        let rows = self.records(0..self.used)?;
        let row = rows.get(position).ok_or(Fault::InvalidState)?;
        // A host can replay a same-slot parent from before a child was
        // linked. Check the immutable backlink before using the name.
        if let Stored::Listed { parent, .. } = row.0
            && parent != position
        {
            let parent_row = rows.get(parent).ok_or(Fault::InvalidState)?;
            let Stored::Listed { at, children, .. } = parent_row.0 else {
                return Err(Fault::InvalidState);
            };
            if parent >= position
                || at != self.readable(parent)?
                || !children.contains(&NonZeroUsize::new(position))
            {
                return Err(Fault::InvalidState);
            }
        }
        row.at(self.readable(position)?)
    }

    pub fn entries(&self, range: Range<usize>) -> Result<Entries<'_>, Fault<H::Error>> {
        Ok(Entries {
            start: self.readable(range.start)?,
            rows: self.records(range)?,
        })
    }

    pub fn set(
        &mut self,
        host: &H,
        budget: &mut Budget,
        position: usize,
        entry: Edit,
    ) -> Result<(), Fault<H::Error>> {
        self.replace(host, budget, position, entry.into())
    }

    /// Each descent selects once, even if guest edits put the same
    /// container under multiple siblings.
    pub fn park(
        &mut self,
        host: &H,
        budget: &mut Budget,
        frame: NonZeroUsize,
        visit: Visit,
        object: ObjectId,
        children: Children,
    ) -> Result<Parent, Fault<H::Error>> {
        if self.first.call.is_none() {
            return Err(Fault::InvalidState);
        }
        // Parent tokens can cross workspaces. Reserve one unique
        // position independent of the frame's relocatable storage.
        let selected = Position::issue(1, None)?.slot;
        let parked = Parked {
            object,
            visit,
            children,
            selected,
        };
        self.replace(host, budget, frame.get(), Entry::Parked(parked))?;
        Ok(Parent { frame, selected })
    }

    pub fn enumerate(
        &mut self,
        host: &H,
        budget: &mut Budget,
        position: usize,
        visit: Visit,
        object: ObjectId,
    ) -> Result<Ticket, Fault<H::Error>> {
        let (record, ticket) = Enumeration::new(visit, object)?;
        self.replace(host, budget, position, Entry::Enumerating(record))?;
        Ok(ticket)
    }

    fn replace(
        &mut self,
        host: &H,
        budget: &mut Budget,
        position: usize,
        entry: Entry,
    ) -> Result<(), Fault<H::Error>> {
        self.check_account(budget)?;
        if position < self.floor() {
            return Err(Fault::InvalidState);
        }
        let records = Self::write(host, budget, &mut self.buffer)?
            .get_mut(..self.used)
            .ok_or(Fault::Capacity)?;
        *records.get_mut(position).ok_or(Fault::InvalidState)? =
            JsonRecord::new(self.first.offset(position)?, entry);
        Ok(())
    }

    /// Both buffers remain charged while copying. The suffix stays
    /// invisible until its caller finishes initializing the records.
    async fn reserve(
        &mut self,
        host: &H,
        budget: &mut Budget,
        count: usize,
    ) -> Result<Range<usize>, Fault<H::Error>> {
        self.check_account(budget)?;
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
            let first = Position::issue(capacity, self.first.call)?;
            let mut from = self.first;
            let mut to = first;
            for (dst, src) in prefix.iter_mut().zip(old) {
                memory.charge_fuel(host, 1).await?;
                *dst = src.relocate(from, to)?;
                from = from.offset(1)?;
                to = to.offset(1)?;
            }
            memory.check(host)?;
            let charge = memory.prepare_replacement(old_bytes)?;
            self.first = first;
            charge.install(&mut self.buffer, buffer);
        }
        budget.check(host)?;
        Ok(base..end)
    }

    pub async fn prepare<'a, 's>(
        &'a mut self,
        host: &H,
        budget: &mut Budget,
        input: Measured<'s>,
    ) -> Result<Prepared<'a, 's>, Fault<H::Error>> {
        let range = pin!(self.reserve(host, budget, input.count)).await?;
        let end = range.end;
        let records = Self::write(host, budget, &mut self.buffer)?
            .get_mut(range)
            .ok_or(Fault::Capacity)?;
        Ok(Prepared {
            id: CALLBACKS.issue().ok_or(Fault::Overflow)?,
            input,
            records,
            used: &mut self.used,
            end,
        })
    }

    /// Index first occurrences without exposing editable links. Walk only
    /// forward in this call and publish the parent and leaf on one write.
    async fn list(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        base: usize,
        value: Value,
    ) -> Result<bool, Fault<H::Error>> {
        self.check_account(budget)?;
        heap.check_payer(budget)?;
        if base < self.floor() || base > self.used {
            return Err(Fault::InvalidState);
        }
        let Some((key, name)) = ListedName::new(host, budget, heap, value)? else {
            return Ok(false);
        };
        let mut index = base;
        let mut depth = 0_usize;
        let mut parent = None;
        while index < self.used {
            budget.charge_fuel(host, 1).await?;
            let row = self
                .records(0..self.used)?
                .get(index)
                .ok_or(Fault::InvalidState)?;
            let Stored::Listed {
                at,
                name: existing,
                children,
                ..
            } = row.0
            else {
                return Err(Fault::InvalidState);
            };
            if at != self.first.offset(index)? {
                return Err(Fault::InvalidState);
            }
            if existing == name {
                budget.check(host)?;
                return Ok(true);
            }
            let edge = name.edge(depth).ok_or(Fault::InvalidState)?;
            let Some(next) = *children.get(edge).ok_or(Fault::InvalidState)? else {
                parent = Some((index, edge, existing));
                break;
            };
            if next.get() <= index || next.get() >= self.used {
                return Err(Fault::InvalidState);
            }
            depth = depth.checked_add(1).ok_or(Fault::Overflow)?;
            index = next.get();
        }
        let range = pin!(self.reserve(host, budget, 1)).await?;
        let records = Self::write(host, budget, &mut self.buffer)?;
        let (leaf, prefix) = records
            .get_mut(..range.end)
            .and_then(<[_]>::split_last_mut)
            .ok_or(Fault::Capacity)?;
        let position = self.first.offset(range.start)?;
        if let Some((index, edge, expected)) = parent {
            let row = prefix.get_mut(index).ok_or(Fault::InvalidState)?;
            let Stored::Listed {
                at,
                name: existing,
                children,
                ..
            } = &mut row.0
            else {
                return Err(Fault::InvalidState);
            };
            let child = children.get_mut(edge).ok_or(Fault::InvalidState)?;
            if *at != self.first.offset(index)? || *existing != expected || child.is_some() {
                return Err(Fault::InvalidState);
            }
            *child = Some(NonZeroUsize::new(range.start).ok_or(Fault::InvalidState)?);
        }
        leaf.0 = Stored::Listed {
            at: position,
            key,
            name,
            children: [None; 2],
            parent: index,
        };
        self.used = range.end;
        Ok(true)
    }

    pub fn push<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        entry: Edit,
    ) -> impl Future<Output = Result<usize, Fault<H::Error>>> + 'a {
        self.append(host, budget, entry.into())
    }

    async fn append(
        &mut self,
        host: &H,
        budget: &mut Budget,
        entry: Entry,
    ) -> Result<usize, Fault<H::Error>> {
        let range = pin!(self.reserve(host, budget, 1)).await?;
        let records = Self::write(host, budget, &mut self.buffer)?;
        *records.get_mut(range.start).ok_or(Fault::Capacity)? =
            JsonRecord::new(self.first.offset(range.start)?, entry);
        self.used = range.end;
        Ok(range.start)
    }

    /// Capture enumerable names before guest code can alter the object.
    pub async fn names(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<Range<usize>, Fault<H::Error>> {
        self.check_account(budget)?;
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
                pin!(self.push(host, budget, Edit::Key(Key::Name(name)))).await?;
            }
        }
        budget.check(host)?;
        batch.commit();
        Ok(base..self.used)
    }

    /// The parse batch lends the heap separately from the scratch records.
    /// Admit its invocation and payer before creating a holder or spending callback fuel.
    pub fn root_visit(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut ParseHeap<Batch<'_, H>>,
        document: Document,
    ) -> Result<Visit, Fault<H::Error>> {
        if self.first.call != Some(heap.call) {
            return Err(Fault::InvalidState);
        }
        self.check_account(budget)?;
        heap.check_payer(budget)?;
        let base = document.root();
        let root = self.original(document, base)?;
        let (holder, name) = holder(host, budget, heap, root.initial())?;
        Ok(Visit::new(0, holder, name, Some(base), None))
    }

    /// A host can move a valid token while the reviver runs. Read its
    /// value and span together, at the position where it was materialized.
    pub fn original(
        &self,
        document: Document,
        index: OriginalIndex,
    ) -> Result<Original, Fault<H::Error>> {
        let position = index.get();
        let Entry::Original(record) = self.read(position)? else {
            return Err(Fault::InvalidState);
        };
        let offset = match record.sibling {
            Sibling::Root => 0,
            Sibling::Attached { index, .. } => index.get(),
        };
        if position >= document.end
            || position.checked_sub(document.start()) != Some(offset)
            || !record.id.matches(&CALLBACKS, document.stamp)
        {
            return Err(Fault::InvalidState);
        }
        Ok(record)
    }

    /// Locate the last occurrence by name, never by the rounded value.
    /// Host storage may return stale records, so links must still descend
    /// within the active invocation.
    pub async fn original_child(
        &self,
        host: &H,
        budget: &mut Budget,
        active: Document,
        parent: Option<OriginalIndex>,
        name: StringId,
    ) -> Result<Option<OriginalIndex>, Fault<H::Error>> {
        self.check_account(budget)?;
        let Some(parent) = parent else {
            return Ok(None);
        };
        let record = self.original(active, parent)?;
        let parent = parent.get();
        let mut next = record.last;
        let mut before = active.end;
        while let Some(relative) = next {
            budget.charge_fuel(host, 1).await?;
            let position = active
                .start()
                .checked_add(relative.get())
                .ok_or(Fault::Overflow)?;
            if position <= parent || position >= before {
                return Err(Fault::InvalidState);
            }
            let child = OriginalIndex::new(position).ok_or(Fault::Overflow)?;
            let record = self.original(active, child)?;
            let Sibling::Attached {
                name: key,
                previous,
                parent: owner,
                ..
            } = record.sibling
            else {
                return Err(Fault::InvalidState);
            };
            if parent.checked_sub(active.start()) != Some(owner) {
                return Err(Fault::InvalidState);
            }
            if key == name {
                return Ok(Some(child));
            }
            before = position;
            next = previous;
        }
        Ok(None)
    }

    /// Stage the continuation before publishing a name or wrapper.
    pub async fn save_walk(
        &mut self,
        host: &H,
        budget: &mut Budget,
        walk: &Walk,
    ) -> Result<SavedWalk, Fault<H::Error>> {
        if !self.callbacks() {
            return Err(Fault::Unsupported);
        }
        let id = CALLBACKS.issue().ok_or(Fault::Overflow)?;
        let row = WalkRecord {
            stamp: id.stamp(),
            options: walk.options,
            member: walk.member,
        };
        pin!(self.append(host, budget, Entry::Walk(row))).await?;
        Ok(SavedWalk {
            id,
            parent: walk.parent,
        })
    }

    /// Recover a suspended serializer without releasing its allocation
    /// while the enclosing call is still active.
    pub fn pop_walk(&mut self, saved: SavedWalk) -> Result<Walk, Fault<H::Error>> {
        let end = self.used.checked_sub(1).ok_or(Fault::InvalidState)?;
        let Entry::Walk(row) = self.read(end)? else {
            return Err(Fault::InvalidState);
        };
        let walk = Walk {
            options: row.options,
            member: row.member,
            parent: saved.parent,
        };
        let parts = walk.options.parts();
        if !saved.id.matches(&CALLBACKS, row.stamp)
            || parts < self.floor()
            || parts > end
            || walk
                .parent
                .is_some_and(|parent| parent.get() < parts || parent.get() >= end)
        {
            return Err(Fault::InvalidState);
        }
        self.used = end;
        Ok(walk)
    }

    pub fn truncate<E>(&mut self, budget: &mut Budget, end: usize) -> Result<(), Fault<E>> {
        self.check_account(budget)?;
        if end < self.floor() || end > self.used {
            return Err(Fault::InvalidState);
        }
        if end == 0 {
            let bytes = self
                .buffer
                .capacity()
                .checked_mul(size_of::<JsonRecord>())
                .ok_or(Fault::Overflow)?;
            let refund = budget.memory_refund(bytes).map_err(Fault::widen)?;
            // Detach and settle before calling a host destructor that may unwind.
            let retired = core::mem::replace(&mut self.buffer, Storage::empty());
            self.used = 0;
            refund.commit();
            drop(retired);
        } else {
            self.used = end;
        }
        Ok(())
    }
}

/// Roll back one call's records on completion, refusal or future drop.
pub struct Guard<'a, H: JsonHost> {
    call: Invocation,
    integers: Option<PendingIntegers<()>>,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    work: &'a mut Work<H>,
    base: usize,
}

impl<H: JsonHost> Guard<'_, H> {
    /// Claiming a saved walk consumes the cursor. Its caller can supply
    /// another view, even one financed by this same account.
    pub fn check_context(&self, context: &Context<'_, H>) -> Result<(), Fault<H::Error>> {
        context.check_payer(self.budget)?;
        context.check_table(self.integers)
    }

    pub const fn split(&mut self) -> (&mut Budget, &mut Heap<H>, &mut Work<H>) {
        (self.budget, self.heap, self.work)
    }

    pub const fn base(&self) -> usize {
        self.base
    }

    /// Keep every spelling on this call's heap and search its entire
    /// list, including entries captured before a replacer getter ran.
    pub fn list<'a>(
        &'a mut self,
        host: &'a H,
        value: Value,
    ) -> impl Future<Output = Result<bool, Fault<H::Error>>> + 'a {
        self.work
            .list(host, self.budget, self.heap, self.base, value)
    }

    /// Lend the selected heap through reservation and nested materialization.
    pub const fn split_parse(&mut self) -> (&mut Budget, ParseHeap<&mut Heap<H>>, &mut Work<H>) {
        let heap = ParseHeap {
            heap: &mut *self.heap,
            call: self.call,
        };
        (self.budget, heap, self.work)
    }

    /// The host can cancel when its buffer is destroyed.
    pub fn complete(self, host: &H) -> Result<(), Fault<H::Error>> {
        self.work.truncate(self.budget, self.base)?;
        self.budget.check(host)
    }

    /// Guest execution owns the active records until the continuation resumes.
    /// On refusal, return the guard for cleanup of any pending heap operation.
    pub fn suspend(mut self) -> Result<Callback, (Self, Fault<H::Error>)> {
        match self.park() {
            Ok(callback) => Ok(callback),
            Err(reason) => Err((self, reason)),
        }
    }

    fn park(&mut self) -> Result<Callback, Fault<H::Error>> {
        if self.base < self.work.floor() || self.base > self.work.end() {
            return Err(Fault::InvalidState);
        }
        let (owner, parent) = if let Some((owner, top)) = self.work.top {
            let _table = owner.enter(self.heap)?;
            (owner, Some(top))
        } else {
            (self.heap.suspend_getter(self.integers)?, None)
        };
        let current = CALLBACKS.issue().ok_or(Fault::Overflow)?;
        let callback = Callback {
            current,
            parent,
            base: self.base,
        };
        self.work.first.call = None;
        self.base = self.work.end();
        self.work.top = Some((
            owner,
            Boundary {
                call: self.call,
                stamp: current.stamp(),
                end: self.base,
            },
        ));
        Ok(callback)
    }
}

impl<H: JsonHost> Drop for Guard<'_, H> {
    fn drop(&mut self) {
        self.work.first.call = None;
        let _refund = self.work.truncate::<Infallible>(self.budget, self.base);
    }
}

/// The initial reviver runs inside the transaction that materializes
/// the document. Carry the invocation through nested heap batches.
pub struct ParseHeap<T> {
    heap: T,
    call: Invocation,
}

impl<H: JsonHost, T: DerefMut<Target = Heap<H>>> ParseHeap<T> {
    pub fn reborrow(&mut self) -> ParseHeap<&mut Heap<H>> {
        ParseHeap {
            heap: &mut self.heap,
            call: self.call,
        }
    }

    pub fn batch(&mut self) -> ParseHeap<Batch<'_, H>> {
        ParseHeap {
            heap: self.heap.batch(),
            call: self.call,
        }
    }
}

impl<H: JsonHost> ParseHeap<Batch<'_, H>> {
    pub fn commit(self) {
        self.heap.commit();
    }
}

impl<T: Deref> Deref for ParseHeap<T> {
    type Target = T::Target;
    fn deref(&self) -> &Self::Target {
        &self.heap
    }
}

impl<T: DerefMut> DerefMut for ParseHeap<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.heap
    }
}

/// Equal scratch depths can belong to different calls, including nested
/// primitive conversions that have not allocated any JSON records yet.
#[derive(Clone, Copy)]
pub struct Callback {
    current: Identity,
    parent: Option<Boundary>,
    base: usize,
}

impl core::fmt::Debug for Callback {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str("Callback")
    }
}

/// The active guest callback seals the prefix until the corresponding
/// suspension is claimed. Nested calls can mutate only their suffix.
#[derive(Clone, Copy)]
struct Boundary {
    call: Invocation,
    stamp: Stamp,
    end: usize,
}

/// The input whose nesting depth satisfied the host limit. Equal
/// lengths and record counts do not imply equal depths.
pub struct Measured<'a> {
    source: &'a [u16],
    count: usize,
}

impl<'a> Measured<'a> {
    pub async fn admit<E>(
        host: &impl JsonHost,
        source: &'a [u16],
        charge: impl jillclimb_json::Work<Error = E>,
    ) -> Result<Option<Self>, jillclimb_json::ParseError<E>> {
        let (count, depth) = pin!(jillclimb_json::measure_depth_with(source, charge)).await?;
        if depth > host.max_json_depth() {
            return Ok(None);
        }
        Ok(Some(Self { source, count }))
    }
}

/// Pair the admitted input with the exact unpublished suffix reserved for it.
pub struct Prepared<'a, 's> {
    id: Identity,
    input: Measured<'s>,
    records: &'a mut [JsonRecord],
    used: &'a mut usize,
    end: usize,
}

impl<'a> Prepared<'a, '_> {
    pub async fn parse<E>(
        self,
        charge: impl jillclimb_json::Work<Error = E>,
    ) -> Result<Materialize<'a>, jillclimb_json::ParseError<E>> {
        let count = pin!(jillclimb_json::parse_with(
            self.input.source,
            self.records,
            charge
        ))
        .await?;
        if count != self.records.len() {
            return Err(jillclimb_json::ParseError::Capacity);
        }
        Ok(Materialize {
            id: self.id,
            records: self.records,
            used: self.used,
            end: self.end,
            position: 0,
        })
    }
}

/// Own the unpublished records until every value and link has been assigned.
pub struct Materialize<'a> {
    id: Identity,
    records: &'a mut [JsonRecord],
    used: &'a mut usize,
    end: usize,
    position: usize,
}

impl Materialize<'_> {
    pub const fn records(&self) -> &[JsonRecord] {
        self.records
    }

    /// Dropping the pending value leaves the cursor at the same token.
    pub fn pending<E>(&mut self) -> Result<Option<Pending<'_>>, Fault<E>> {
        let (prefix, tail) = self
            .records
            .split_at_mut_checked(self.position)
            .ok_or(Fault::InvalidState)?;
        let Some(record) = tail.first_mut() else {
            return Ok(None);
        };
        Ok(Some(Pending {
            id: self.id,
            prefix,
            record,
            position: &mut self.position,
        }))
    }

    pub fn finish<E>(self) -> Result<(Value, Document), Fault<E>> {
        if self.position != self.records.len() {
            return Err(Fault::InvalidState);
        }
        let root = self
            .records
            .first()
            .and_then(JsonRecord::original)
            .ok_or(Fault::InvalidState)?;
        let document = Document {
            stamp: self.id.stamp(),
            root: OriginalIndex::new(*self.used).ok_or(Fault::Overflow)?,
            end: self.end,
        };
        *self.used = self.end;
        Ok((root.initial, document))
    }
}

/// Evidence of one finished parse. Offsets, names and values can all
/// repeat when a later invocation reuses this exact scratch extent.
/// Store the issuer in each original row so that a suspended reviver
/// can retain just its stamp without enlarging the VM slot.
#[derive(Clone, Copy)]
pub struct Document {
    stamp: Stamp,
    root: OriginalIndex,
    end: usize,
}

impl Document {
    pub const fn root(self) -> OriginalIndex {
        self.root
    }

    pub const fn start(self) -> usize {
        self.root.get()
    }

    pub const fn contains(self, index: OriginalIndex) -> bool {
        self.start() <= index.get() && index.get() < self.end
    }

    pub const fn end(self) -> usize {
        self.end
    }
}

impl core::fmt::Debug for Document {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Document")
    }
}

/// A reviver can follow the root or a published child, not a raw work
/// offset. Storing the one-past index keeps optional links one word wide.
#[derive(Clone, Copy)]
pub struct OriginalIndex(NonZeroUsize);

impl OriginalIndex {
    fn new(position: usize) -> Option<Self> {
        NonZeroUsize::MIN.checked_add(position).map(Self)
    }

    const fn get(self) -> usize {
        self.0.get().saturating_sub(1)
    }
}

/// Only the current token can publish links into the materialized prefix.
pub struct Pending<'a> {
    id: Identity,
    prefix: &'a mut [JsonRecord],
    record: &'a mut JsonRecord,
    position: &'a mut usize,
}

impl Pending<'_> {
    pub fn record<E>(&self) -> Result<&Record<()>, Fault<E>> {
        self.record.parsed().ok_or(Fault::InvalidState)
    }

    pub fn root<E>(self, initial: Value) -> Result<(), Fault<E>> {
        let record = self.record()?;
        if !self.prefix.is_empty() || record.member() != jillclimb_json::Member::Root {
            return Err(Fault::InvalidState);
        }
        self.record.0 = Stored::Original(Original::new(
            self.id,
            initial,
            record.span(),
            Sibling::Root,
        ));
        *self.position = 1;
        Ok(())
    }

    pub fn attach<E>(self, name: StringId, initial: Value) -> Result<ObjectId, Fault<E>> {
        let record = self.record()?;
        let span = record.span();
        let owner = match record.member() {
            jillclimb_json::Member::Element { parent, .. }
            | jillclimb_json::Member::Property { parent, .. } => parent,
            jillclimb_json::Member::Root => return Err(Fault::InvalidState),
        };
        let Some(JsonRecord(Stored::Original(parent))) = self.prefix.get_mut(owner) else {
            return Err(Fault::InvalidState);
        };
        let Value::Object(object) = parent.initial else {
            return Err(Fault::InvalidState);
        };
        let child = NonZeroUsize::new(*self.position).ok_or(Fault::InvalidState)?;
        let next = child.get().checked_add(1).ok_or(Fault::Overflow)?;
        let sibling = Sibling::Attached {
            name,
            previous: parent.last.replace(child),
            index: child,
            parent: owner,
        };
        self.record.0 = Stored::Original(Original::new(self.id, initial, span, sibling));
        *self.position = next;
        Ok(object)
    }
}

/// Opaque scratch, overwritten before use.
#[derive(Clone, Copy, Default)]
pub struct JsonRecord(Stored);

impl JsonRecord {
    const fn new(position: Position, entry: Entry) -> Self {
        Self(match entry {
            Entry::Empty => Stored::Empty,
            Entry::Parsed(v) => Stored::Parsed(v),
            Entry::Original(v) => Stored::Original(v),
            Entry::Key(v) => Stored::Key(position, v),
            Entry::Part(v) => match v.content {
                Content::Open(frame) => Stored::Open(
                    position,
                    v.depth,
                    v.key,
                    frame.object,
                    frame.parent,
                    frame.cursor,
                ),
                Content::Close { array } => Stored::Close(position, v.depth, v.key, array),
                Content::Scalar(value) => Stored::Scalar(position, v.depth, v.key, value),
            },
            Entry::Visit(v) => Stored::Leaf(position, v),
            Entry::Parked(v) => {
                Stored::Branch(position.call, v.object, v.visit, v.children, v.selected)
            }
            Entry::Enumerating(v) => Stored::Enumerating(v),
            Entry::Walk(v) => Stored::Walk(v),
        })
    }

    /// A growing prefix can contain several suspended callers. Check the
    /// source slot now and preserve its caller for admission on resumption.
    const fn relocate<E>(&self, from: Position, to: Position) -> Result<Self, Fault<E>> {
        let mut copy = *self;
        if let Stored::Key(i, _)
        | Stored::Listed { at: i, .. }
        | Stored::Scalar(i, ..)
        | Stored::Close(i, ..)
        | Stored::Open(i, ..)
        | Stored::Leaf(i, _) = &mut copy.0
        {
            if i.slot != from.slot {
                return Err(Fault::InvalidState);
            }
            i.slot = to.slot;
        }
        Ok(copy)
    }

    fn at<E>(&self, position: Position) -> Result<Entry, Fault<E>> {
        Ok(match self.0 {
            Stored::Empty => Entry::Empty,
            Stored::Parsed(v) => Entry::Parsed(v),
            Stored::Original(v) => Entry::Original(v),
            Stored::Key(i, v) | Stored::Listed { at: i, key: v, .. } if i == position => {
                Entry::Key(v)
            }
            Stored::Open(i, depth, key, object, parent, cursor) if i == position => {
                Entry::Part(Part {
                    depth,
                    key,
                    content: Content::Open(jillclimb_json_output::Frame {
                        object,
                        parent,
                        cursor,
                    }),
                })
            }
            Stored::Close(i, depth, key, array) if i == position => Entry::Part(Part {
                depth,
                key,
                content: Content::Close { array },
            }),
            Stored::Scalar(i, depth, key, value) if i == position => Entry::Part(Part {
                depth,
                key,
                content: Content::Scalar(value),
            }),
            Stored::Branch(call, object, visit, children, selected) if call == position.call => {
                Entry::Parked(Parked {
                    object,
                    visit,
                    children,
                    selected,
                })
            }
            Stored::Leaf(i, visit) if i == position => Entry::Visit(visit),
            Stored::Key(..)
            | Stored::Listed { .. }
            | Stored::Scalar(..)
            | Stored::Close(..)
            | Stored::Open(..)
            | Stored::Branch(..)
            | Stored::Leaf(..) => {
                return Err(Fault::InvalidState);
            }
            Stored::Enumerating(v) => Entry::Enumerating(v),
            Stored::Walk(v) => Entry::Walk(v),
        })
    }

    pub const fn original(&self) -> Option<&Original> {
        if let Stored::Original(ref record) = self.0 {
            Some(record)
        } else {
            None
        }
    }

    pub const fn parsed(&self) -> Option<&Record<()>> {
        if let Stored::Parsed(ref record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

impl From<Record<()>> for JsonRecord {
    fn from(value: Record<()>) -> Self {
        Self(Stored::Parsed(value))
    }
}

impl Slot<()> for JsonRecord {
    fn parsed_mut(&mut self) -> Option<&mut Record<()>> {
        if let Stored::Parsed(ref mut record) = self.0 {
            Some(record)
        } else {
            None
        }
    }
}

/// Keep the workspace offset with the borrowed slice during both output
/// passes. Check each row as it is consumed without a separate scan.
#[derive(Clone, Copy)]
pub struct Entries<'a> {
    start: Position,
    rows: &'a [JsonRecord],
}

impl<'a> Entries<'a> {
    pub fn iter<E>(self) -> impl Iterator<Item = Result<Entry, Fault<E>>> + 'a {
        let mut rows = self.rows.iter();
        let mut next = Some(self.start);
        core::iter::from_fn(move || {
            let row = rows.next()?;
            let Some(position) = next else {
                return Some(Err(Fault::Overflow));
            };
            next = position
                .slot
                .checked_sub(1)
                .map(|slot| Position { slot, ..position });
            Some(row.at(position))
        })
    }
}

/// Process-unique invocation, restored only from a claimed callback.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Invocation(NonZeroU64);

/// Reserve a descending range once per host allocation. The admitted
/// extent bounds its offsets. Growth transfers live rows under the old
/// range before publishing either the new range or the new storage.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Position {
    slot: u64,
    call: Option<Invocation>,
}

impl Position {
    fn issue<E>(capacity: usize, call: Option<Invocation>) -> Result<Self, Fault<E>> {
        static LEFT: AtomicU64 = AtomicU64::new(u64::MAX);
        let count = u64::try_from(capacity).map_err(|_| Fault::Overflow)?;
        LEFT.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(count))
            .map(|slot| Self { slot, call })
            .map_err(|_| Fault::Overflow)
    }

    fn offset<E>(self, offset: usize) -> Result<Self, Fault<E>> {
        let offset = u64::try_from(offset).map_err(|_| Fault::Overflow)?;
        self.slot
            .checked_sub(offset)
            .map(|slot| Self { slot, ..self })
            .ok_or(Fault::InvalidState)
    }
}

#[derive(Clone, Copy, Default)]
enum Stored {
    #[default]
    Empty,
    Parsed(Record<()>),
    Original(Original),
    Key(Position, Key),
    Listed {
        at: Position,
        key: Key,
        name: ListedName,
        children: [Option<NonZeroUsize>; 2],
        // The first row has no incoming edge and names itself.
        parent: usize,
    },
    // Share the record tag with content and branch presence. This keeps
    // the selecting cursor and heap owner within the paid row.
    Open(
        Position,
        usize,
        Option<Key>,
        ObjectId,
        Option<jillclimb_json_output::FrameCursor>,
        Children,
    ),
    Scalar(Position, usize, Option<Key>, jillclimb_json_output::Scalar),
    Close(Position, usize, Option<Key>, bool),
    // Parent seals the exact frame index and selection. Its unique caller
    // survives relocation without an additional allocation-relative slot.
    Branch(Option<Invocation>, ObjectId, Visit, Children, u64),
    Leaf(Position, Visit),
    Enumerating(Enumeration),
    Walk(WalkRecord),
}

#[derive(Clone, Copy, Default)]
pub enum Entry {
    #[default]
    Empty,
    Parsed(Record<()>),
    Original(Original),
    Key(Key),
    Part(Part),
    Visit(Visit),
    Parked(Parked),
    Enumerating(Enumeration),
    Walk(WalkRecord),
}

/// Only ordinary scratch can be supplied by a caller. Rows carrying
/// document or continuation identities are issued inside their workspace.
#[derive(Clone, Copy, Default)]
pub enum Edit {
    #[default]
    Empty,
    Key(Key),
    Part(Part),
    Visit(Visit),
}

impl From<Edit> for Entry {
    fn from(edit: Edit) -> Self {
        match edit {
            Edit::Empty => Self::Empty,
            Edit::Key(key) => Self::Key(key),
            Edit::Part(part) => Self::Part(part),
            Edit::Visit(visit) => Self::Visit(visit),
        }
    }
}

/// Keep the ancestor on the trusted continuation. Its former space in
/// host storage identifies the exact member and options saved together.
#[derive(Clone, Copy)]
pub struct SavedWalk {
    id: Identity,
    parent: Option<FrameIndex>,
}

impl core::fmt::Debug for SavedWalk {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SavedWalk")
    }
}

#[derive(Clone, Copy)]
pub struct WalkRecord {
    stamp: Stamp,
    options: Options,
    member: Member,
}

/// Children link back through their siblings in reverse source order.
/// The first matching name is the last occurrence of a duplicate.
#[derive(Clone, Copy)]
pub struct Original {
    id: Identity,
    initial: Value,
    start: usize,
    end: usize,
    sibling: Sibling,
    last: Option<NonZeroUsize>,
}

impl Original {
    const fn new(id: Identity, initial: Value, span: Range<usize>, sibling: Sibling) -> Self {
        Self {
            id,
            initial,
            start: span.start,
            end: span.end,
            sibling,
            last: None,
        }
    }

    pub const fn initial(&self) -> Value {
        self.initial
    }

    pub const fn span(&self) -> Range<usize> {
        self.start..self.end
    }
}

#[derive(Clone, Copy)]
enum Sibling {
    Root,
    Attached {
        index: NonZeroUsize,
        parent: usize,
        name: StringId,
        previous: Option<NonZeroUsize>,
    },
}

#[derive(Clone, Copy)]
pub struct Visit {
    depth: usize,
    holder: ObjectId,
    name: StringId,
    original: Option<OriginalIndex>,
    parent: Option<Parent>,
}

impl Visit {
    pub const fn new(
        depth: usize,
        holder: ObjectId,
        name: StringId,
        original: Option<OriginalIndex>,
        parent: Option<Parent>,
    ) -> Self {
        Self {
            depth,
            holder,
            name,
            original,
            parent,
        }
    }

    pub const fn depth(&self) -> usize {
        self.depth
    }

    pub const fn holder(&self) -> ObjectId {
        self.holder
    }

    pub const fn name(&self) -> StringId {
        self.name
    }

    pub const fn parent(&self) -> Option<Parent> {
        self.parent
    }

    pub const fn original(&self) -> Option<OriginalIndex> {
        self.original
    }

    pub const fn forget_original(&mut self) {
        self.original = None;
    }
}

/// A host row for an earlier selection can have the right slot and
/// invocation. Only the selecting parent can supply the next cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parent {
    frame: NonZeroUsize,
    selected: u64,
}

impl Parent {
    pub const fn frame(self) -> NonZeroUsize {
        self.frame
    }

    pub fn read<H>(
        self,
        work: &Work<H>,
        holder: ObjectId,
    ) -> Result<(Visit, Children), Fault<H::Error>>
    where
        H: JsonHost,
    {
        let Entry::Parked(parked) = work.read(self.frame.get())? else {
            return Err(Fault::InvalidState);
        };
        if parked.selected != self.selected || parked.object != holder {
            return Err(Fault::InvalidState);
        }
        Ok((parked.visit, parked.children))
    }
}

/// A suspended cursor cannot be installed as an ordinary scratch edit.
#[derive(Clone, Copy)]
pub struct Parked {
    object: ObjectId,
    visit: Visit,
    children: Children,
    selected: u64,
}

/// An enumeration still waiting for guest code has no branch cursor.
/// Keep its immutable inputs in the paid frame and only the ticket on
/// the continuation. Reused sibling frames cannot claim that ticket.
#[derive(Clone, Copy)]
pub struct Enumeration {
    id: Identity,
    depth: usize,
    holder: ObjectId,
    name: StringId,
    original: Option<OriginalIndex>,
    parent: Option<Parent>,
    object: ObjectId,
}

impl Enumeration {
    fn new<E>(visit: Visit, object: ObjectId) -> Result<(Self, Ticket), Fault<E>> {
        let id = CALLBACKS.issue().ok_or(Fault::Overflow)?;
        let record = Self {
            id,
            depth: visit.depth,
            holder: visit.holder,
            name: visit.name,
            original: visit.original,
            parent: visit.parent,
            object,
        };
        Ok((record, Ticket(id.stamp())))
    }

    pub fn finish<E>(self, ticket: Ticket) -> Result<(Visit, ObjectId), Fault<E>> {
        if !self.id.matches(&CALLBACKS, ticket.0) {
            return Err(Fault::InvalidState);
        }
        Ok((
            Visit {
                depth: self.depth,
                holder: self.holder,
                name: self.name,
                original: self.original,
                parent: self.parent,
            },
            self.object,
        ))
    }
}

#[derive(Clone, Copy)]
pub struct Ticket(Stamp);

impl core::fmt::Debug for Ticket {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Ticket")
    }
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
