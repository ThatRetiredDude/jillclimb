//! ECMA-262 §14.7.5.9–10. Snapshot each object's string keys on its
//! first visit. Look up descriptors again when consuming the snapshot.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep};
use jillclimb_descriptor_value::requires_dispatch;
use jillclimb_heap::{
    Batch, ForIn, ForInId, ForInKeyId, ForInList, Heap, HeapHost, KeyBuilder, ObjectKind,
};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::Array;
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault};
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

/// The guest frame owns temporary shadows until this step yields.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    scan: Scan,
    request: Request,
}

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.scan.shadows.keys().release(budget, heap)
    }

    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scan = self.scan;
        match self.request {
            Request::Keys => scan.pending = Pending::Fresh(Array::new(heap, value)?),
            Request::Parent => {
                if let Value::Object(parent) = value {
                    scan.object = parent;
                    return scan.request(heap, Request::Keys);
                }
                if !matches!(value, Value::Null) {
                    return Err(Fault::InvalidState);
                }
                let empty = ForIn::new(None);
                heap.batch()
                    .commit_for_in(host, budget, scan.initial.iterator, empty)?;
                return Ok(DONE);
            }
            Request::Attributes(name) => {
                if let Some(attributes) =
                    jillclimb_proxy_trap::attributes(host, budget, heap, value)?
                {
                    if attributes.enumerable {
                        return pin!(scan.publish(host, budget, heap, name)).await;
                    }
                    pin!(
                        scan.shadows
                            .push(host, budget, heap, PropertyKey::String(name))
                    )
                    .await?;
                }
            }
        }
        scan.inspect(host, budget, heap).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Request {
    Keys,
    Parent,
    Attributes(StringId),
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    initial: Cursor,
    object: ObjectId,
    pending: Pending,
    shadows: KeyBuilder,
}

impl Scan {
    async fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        initial: Cursor,
        object: ObjectId,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let scan = Self {
            initial,
            object,
            pending: Pending::Saved(initial.state.pending),
            shadows: KeyBuilder::begin(host, budget, heap)?,
        };
        let mut scope = KeyScope::new(scan.shadows.keys(), budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = if initial.state.visited.is_none() {
            scan.request(heap, Request::Keys)
        } else {
            scan.inspect(host, budget, heap).await
        };
        scope.finish(step)
    }

    fn request<H>(
        self,
        heap: &Heap<H>,
        request: Request,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let resume = Resume {
            scan: self,
            request,
        };
        let method = match request {
            Request::Keys => ReflectMethod::OwnKeys,
            Request::Parent => ReflectMethod::GetPrototypeOf,
            Request::Attributes(name) => {
                return jillclimb_proxy_trap::own_attributes(
                    heap,
                    self.object,
                    PropertyKey::String(name),
                    resume,
                );
            }
        };
        jillclimb_proxy_trap::reflect(
            heap,
            method,
            Arguments::One(Value::Object(self.object)),
            resume,
        )
    }

    async fn inspect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        'keys: while let Some(name) = self
            .pending
            .next(host, budget, heap, self.initial.iterator)
            .await?
        {
            if self.initial.seen(host, budget, heap, name).await? {
                continue;
            }
            let mut shadows = self.shadows.keys();
            while let Some(key) = shadows.next(host, budget, heap)? {
                budget.enter(host).await?;
                if key == PropertyKey::String(name) {
                    continue 'keys;
                }
            }
            return self.request(heap, Request::Attributes(name));
        }
        self.request(heap, Request::Parent)
    }

    /// Until publication, a throw, cancellation or storage refusal leaves
    /// the private iterator and all its persistent links untouched.
    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: StringId,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut cursor = self.initial;
        let mut slots = 1usize;
        let mut shadows = self.shadows.keys();
        while shadows.next(host, budget, heap)?.is_some() {
            budget.enter(host).await?;
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if let Pending::Fresh(list) = self.pending {
            let count = usize::try_from(list.length()).map_err(|_| Fault::Overflow)?;
            slots = slots.checked_add(count).ok_or(Fault::Overflow)?;
        }
        pin!(heap.reserve(host, budget, slots, 0)).await?;
        let mut batch = heap.batch();
        cursor.state.object = Some(self.object);
        shadows.rewind();
        while let Some(key) = shadows.next(host, budget, &batch)? {
            budget.enter(host).await?;
            let PropertyKey::String(hidden) = key else {
                return Err(Fault::InvalidState);
            };
            cursor.visit(host, budget, &mut batch, hidden)?;
        }
        match self.pending {
            Pending::Saved(head) => cursor.state.pending = head,
            Pending::Fresh(mut list) => {
                cursor.state.pending = None;
                let mut tail = None;
                while let Some(key) = list.next(host, budget, &batch)? {
                    budget.enter(host).await?;
                    cursor.append(host, budget, &mut batch, key, &mut tail)?;
                }
            }
        }
        // Snapshot restore rebuilds both lists in slot order and requires
        // a visit following every live pending queue.
        cursor.visit(host, budget, &mut batch, name)?;
        batch.commit_for_in(host, budget, cursor.iterator, cursor.state)?;
        Ok(Complete(Return(Value::String(name))))
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Saved(Option<ForInKeyId>),
    Fresh(Array),
}

impl Pending {
    async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        iterator: ForInId,
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Saved(pending) => {
                let Some(id) = *pending else {
                    return Ok(None);
                };
                budget.charge_fuel(host, 1).await?;
                let key = heap.for_in_key(iterator, id, ForInList::Pending)?;
                *pending = key.next;
                Ok(Some(key.name))
            }
            Self::Fresh(list) => {
                while let Some(key) = list.next(host, budget, heap)? {
                    budget.enter(host).await?;
                    if let PropertyKey::String(name) = key {
                        return Ok(Some(name));
                    }
                }
                Ok(None)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    iterator: ForInId,
    state: ForIn,
}

impl Cursor {
    /// One step can pass through several objects without yielding. Reserve
    /// enough for that case so the whole step can commit in one batch.
    async fn capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<(usize, usize)>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut slots = 0usize;
        let mut units = 0usize;
        let mut object = self.state.object;
        if self.state.pending.is_some() {
            let mut pending = self.state.pending;
            while let Some(id) = pending {
                budget.charge_fuel(host, 1).await?;
                pending = heap.for_in_key(self.iterator, id, ForInList::Pending)?.next;
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
            object = heap.prototype(object.ok_or(Fault::InvalidState)?)?;
        }
        let mut remaining = heap.slot_count()?;
        while let Some(id) = object {
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            let kind = heap.kind(id)?;
            if requires_dispatch(kind) {
                return Ok(None);
            }
            budget.enter(host).await?;
            let count = heap.own_key_count_funded(host, budget, id).await?;
            // Pending and visited lists use at most one record each per key.
            slots = slots
                .checked_add(count.checked_mul(2).ok_or(Fault::Overflow)?)
                .ok_or(Fault::Overflow)?;
            let synthetic = if let ObjectKind::String(text) = kind {
                heap.string(text)?
                    .len()
                    .checked_add(1)
                    .ok_or(Fault::Overflow)?
            } else {
                usize::from(matches!(kind, ObjectKind::Array { .. }))
            };
            // Virtual array/string length and decimal index names may need
            // interning. A u32 index has at most ten decimal digits.
            slots = slots.checked_add(synthetic).ok_or(Fault::Overflow)?;
            units = units
                .checked_add(synthetic.checked_mul(10).ok_or(Fault::Overflow)?)
                .ok_or(Fault::Overflow)?;
            object = heap.prototype(id)?;
        }
        Ok(Some((slots, units)))
    }

    async fn capture<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        object: ObjectId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut keys = batch.own_keys(host, budget, object)?;
        let mut tail = None;
        while let Some(key) = keys.next_funded(host, budget, batch).await? {
            self.append(host, budget, batch, key, &mut tail)?;
        }
        Ok(())
    }

    fn append<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        key: PropertyKey,
        tail: &mut Option<ForInKeyId>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let PropertyKey::String(name) = key {
            let id = batch.push_for_in_key(
                host,
                budget,
                self.iterator,
                ForInList::Pending,
                name,
                *tail,
            )?;
            self.state.pending.get_or_insert(id);
            *tail = Some(id);
        }
        Ok(())
    }

    async fn seen<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut next = self.state.visited;
        while let Some(id) = next {
            budget.charge_fuel(host, 1).await?;
            let key = heap.for_in_key(self.iterator, id, ForInList::Visited)?;
            if key.name == name {
                return Ok(true);
            }
            next = key.next;
        }
        Ok(false)
    }

    fn visit<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        name: StringId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.state.visited = Some(batch.push_for_in_key(
            host,
            budget,
            self.iterator,
            ForInList::Visited,
            name,
            self.state.visited,
        )?);
        Ok(())
    }

    async fn advance<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(object) = self.state.object {
            if self.state.pending.is_none() {
                self.capture(host, budget, batch, object).await?;
            }
            // Ordinary own keys are distinct. Newly visited names can
            // shadow the next prototype, never another key in this list.
            let earlier = *self;
            while let Some(id) = self.state.pending {
                budget.charge_fuel(host, 1).await?;
                let key = batch.for_in_key(self.iterator, id, ForInList::Pending)?;
                self.state.pending = key.next;
                if earlier.seen(host, budget, batch, key.name).await? {
                    continue;
                }
                let Some(desc) = batch.own(host, budget, object, PropertyKey::String(key.name))?
                else {
                    continue;
                };
                // A non-enumerable own property still shadows inherited names.
                self.visit(host, budget, batch, key.name)?;
                if desc.enumerable {
                    return Ok(Value::String(key.name));
                }
            }
            self.state.object = batch.prototype(object)?;
        }
        self.state.visited = None;
        Ok(Value::Undefined)
    }
}

/// The nullish case starts already exhausted. Primitive wrappers and the
/// iterator become visible together, even if the host cancels construction.
pub async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let slots = if matches!(object, Value::Null | Value::Undefined | Value::Object(_)) {
        1
    } else {
        2
    };
    pin!(heap.reserve(host, budget, slots, 0)).await?;
    let mut batch = heap.batch();
    let object = to_object_in(host, budget, &mut batch, object)?;
    let id = batch.start_for_in(host, budget, object)?;
    budget.check(host)?;
    batch.commit();
    // The private frame slot has the same storage type as an ordinary
    // register. This index cannot resolve as any ECMAScript value.
    Ok(Value::Object(ObjectId::new(id.0)))
}

/// Return a string key or undefined on exhaustion. No guest property or
/// method on the iterator controls traversal or grants access to its state.
pub async fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    enumerator: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(begin(host, budget, heap, enumerator)).await?;
    match step {
        Complete(Return(value)) => Ok(value),
        Complete(_) => Err(Fault::Unsupported),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
            resume.abandon(budget, heap)?;
            Err(Fault::Unsupported)
        }
    }
}

/// Advance one level at a time. An exotic object can require guest
/// internal methods, even if only a prototype is intercepted.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    enumerator: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(iterator) = enumerator else {
        return Err(Fault::InvalidState);
    };
    let iterator = ForInId(iterator.index());
    let state = heap.for_in(iterator)?;
    let ForIn {
        object,
        pending,
        visited,
    } = state;
    let Some(current) = object else {
        if pending.is_some() || visited.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        return Ok(DONE);
    };
    if pending.is_some() && visited.is_none() {
        return Err(Fault::InvalidState);
    }
    if let Some(head) = visited {
        heap.for_in_key(iterator, head, ForInList::Visited)?;
    }
    let initial = Cursor { iterator, state };
    if requires_dispatch(heap.kind(current)?) {
        return Scan::begin(host, budget, heap, initial, current).await;
    }
    let mut cursor = initial;
    if pending.is_none() && visited.is_some() {
        // The previous step yielded this level's final key. Read the
        // prototype now, after any change made by the intervening loop body.
        cursor.state.object = heap.prototype(current)?;
    }
    let Some((slots, units)) = cursor.capacity(host, budget, heap).await? else {
        return Scan::begin(host, budget, heap, initial, current).await;
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let value = cursor.advance(host, budget, &mut batch).await?;
    batch.commit_for_in(host, budget, iterator, cursor.state)?;
    Ok(Complete(Return(value)))
}

pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let scope = KeyScope::new(state.scan.shadows.keys(), budget, heap);
    async move {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        budget.charge_fuel(host, 1).await?;
        let initial = state.scan.initial;
        if heap.for_in(initial.iterator)? != initial.state {
            return Err(Fault::InvalidState);
        }
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        let step = if result.is_err() {
            Ok(Complete(Throw(value)))
        } else {
            pin!(state.advance(host, budget, heap, value)).await
        };
        scope.finish(step)
    }
}
