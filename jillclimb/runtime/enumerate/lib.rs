//! ECMA-262 §14.7.5.9–10. Snapshot each object's string keys on its
//! first visit. Look up descriptors again when consuming the snapshot.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::CallStep;
use jillclimb_call::CallStep::Complete;
use jillclimb_descriptor_value::requires_dispatch;
use jillclimb_heap::{
    BuilderReply, ForInId, ForInKeyId, ForInList, ForInScan, Heap, HeapHost, KeyBuilder, ObjectKind,
};
use jillclimb_key_list::Array;
use jillclimb_key_scope::{KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::Reflect;
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

/// The guest frame owns temporary shadows until this step yields.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    shadows: BuilderReply,
    initial: ForInScan,
    object: ObjectId,
    pending: Request,
}

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }

    fn finish<H>(
        scope: KeyScope<'_, H, Self>,
        step: Result<CallStep<Question>, Fault<H::Error>>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = match step {
            Ok(step) => step,
            Err(error) => return scope.finish(Err(error)),
        };
        let question = match step {
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
            Complete(done) => return scope.finish(Ok(Complete(done))),
        };
        let shadows = scope.suspend_builder(question.shadows)?;
        Ok(step.map_resume(|question| Self {
            shadows,
            initial: question.initial,
            object: question.object,
            pending: question.pending,
        }))
    }
}

type Question = Scan<Request>;

impl Question {
    fn request<H>(self, heap: &Heap<H>) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let method = match self.pending {
            Request::Keys => Reflect::OwnKeys,
            Request::Parent => Reflect::GetPrototypeOf,
            Request::Attributes(name, _) => {
                return jillclimb_proxy_trap::own_attributes(
                    heap,
                    self.object,
                    PropertyKey::String(name),
                    self,
                );
            }
        };
        jillclimb_proxy_trap::reflect(heap, self.object, method, self)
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
        let scan = match self.pending {
            Request::Keys => self.with(Pending::Fresh(Array::new(heap, value)?)),
            Request::Parent => {
                if let Value::Object(parent) = value {
                    return Self {
                        object: parent,
                        pending: Request::Keys,
                        ..self
                    }
                    .request(heap);
                }
                if !matches!(value, Value::Null) {
                    return Err(Fault::InvalidState);
                }
                self.initial.stage(host, budget, heap)?.commit(None)?;
                return Ok(Complete(Return(Value::Undefined)));
            }
            Request::Attributes(name, pending) => {
                let mut scan = self.with(pending);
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
                scan
            }
        };
        scan.inspect(host, budget, heap).await
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        Retained::reply(self.shadows.reply())
    }
}

#[derive(Clone, Copy, Debug)]
enum Request {
    Keys,
    Parent,
    Attributes(StringId, Pending),
}

#[derive(Clone, Copy, Debug)]
struct Scan<P = Pending> {
    initial: ForInScan,
    object: ObjectId,
    pending: P,
    shadows: KeyBuilder,
}

impl<P> Scan<P> {
    const fn with<Q>(&self, pending: Q) -> Scan<Q> {
        Scan {
            initial: self.initial,
            object: self.object,
            pending,
            shadows: self.shadows,
        }
    }
}

impl Scan {
    async fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        initial: ForInScan,
        object: ObjectId,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let scan = Self {
            initial,
            object,
            pending: Pending::Saved,
            shadows: KeyBuilder::begin(host, budget, heap)?,
        };
        let mut scope = KeyScope::start(scan.shadows.keys(), budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = if initial.saved().visited.is_none() {
            scan.with(Request::Keys).request(heap)
        } else {
            scan.inspect(host, budget, heap).await
        };
        Resume::finish(scope, step)
    }

    async fn inspect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<CallStep<Question>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        'keys: while let Some(name) = self
            .pending
            .next(host, budget, heap, &mut self.initial)
            .await?
        {
            if Cursor::from(self.initial)
                .seen(host, budget, heap, name)
                .await?
            {
                continue;
            }
            let mut shadows = self.shadows.keys();
            while let Some(key) = shadows.next(host, budget, heap)? {
                budget.enter(host).await?;
                if key == PropertyKey::String(name) {
                    continue 'keys;
                }
            }
            return self
                .with(Request::Attributes(name, self.pending))
                .request(heap);
        }
        self.with(Request::Parent).request(heap)
    }

    /// Until publication, a throw, cancellation or storage refusal leaves
    /// the private iterator and all its persistent links untouched.
    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: StringId,
    ) -> Result<CallStep<Question>, Fault<H::Error>>
    where
        H: HeapHost,
    {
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
        let mut batch = self.initial.stage(host, budget, heap)?;
        shadows.rewind();
        loop {
            let (budget, heap) = batch.read();
            let Some(key) = shadows.next(host, budget, heap)? else {
                break;
            };
            budget.enter(host).await?;
            let PropertyKey::String(hidden) = key else {
                return Err(Fault::InvalidState);
            };
            batch.visit(hidden)?;
        }
        if let Pending::Fresh(mut list) = self.pending {
            let mut queue = batch.queue()?;
            loop {
                let (budget, heap) = queue.read();
                let Some(key) = list.next(host, budget, heap)? else {
                    break;
                };
                budget.enter(host).await?;
                queue.append(key)?;
            }
            batch = queue.finish()?;
        }
        let value = batch.commit(Some((self.object, name)))?;
        Ok(Complete(Return(value)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Saved,
    Fresh(Array),
}

impl Pending {
    async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        scan: &mut ForInScan,
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Saved => scan.pop(host, budget, heap).await,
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

struct Cursor {
    scan: ForInScan,
    object: Option<ObjectId>,
    visited: Option<ForInKeyId>,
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
        let mut object = self.object;
        if let Some(head) = self.scan.saved().pending {
            let mut pending = Some(head);
            while let Some(id) = pending {
                budget.charge_fuel(host, 1).await?;
                pending = heap
                    .for_in_key(self.scan.owner(), id, ForInList::Pending)?
                    .next;
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
            object = heap.prototype(self.scan.object())?;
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
        let mut next = self.visited;
        while let Some(id) = next {
            budget.charge_fuel(host, 1).await?;
            let key = heap.for_in_key(self.scan.owner(), id, ForInList::Visited)?;
            if key.name == name {
                return Ok(true);
            }
            next = key.next;
        }
        Ok(false)
    }

    async fn advance<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = self.scan.stage(host, budget, heap)?;
        while let Some(object) = self.object {
            if !batch.has_pending() {
                batch = batch.capture(object).await?;
            }
            // Ordinary own keys are distinct. Newly visited names can
            // shadow the next prototype, never another key in this list.
            self.visited = batch.visited();
            while let Some(name) = batch.pop().await? {
                let (budget, heap) = batch.read();
                if self.seen(host, budget, heap, name).await? {
                    continue;
                }
                let Some(desc) = heap.own(host, budget, object, PropertyKey::String(name))? else {
                    continue;
                };
                if desc.enumerable {
                    return batch.commit(Some((object, name)));
                }
                // A non-enumerable own property still shadows inherited names.
                batch.visit(name)?;
            }
            self.object = batch.prototype(object)?;
        }
        batch.commit(None)
    }
}

impl From<ForInScan> for Cursor {
    fn from(scan: ForInScan) -> Self {
        Self {
            scan,
            object: Some(scan.object()),
            visited: scan.saved().visited,
        }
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
    heap.check_payer(budget)?;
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let Value::Object(iterator) = enumerator else {
        return Err(Fault::InvalidState);
    };
    let iterator = ForInId(iterator.index());
    let Some(initial) = ForInScan::open(heap, iterator)? else {
        budget.check(host)?;
        return Ok(DONE);
    };
    let current = initial.object();
    if requires_dispatch(heap.kind(current)?) {
        return Scan::begin(host, budget, heap, initial, current).await;
    }
    let mut cursor = Cursor::from(initial);
    if initial.saved().pending.is_none() && cursor.visited.is_some() {
        // The previous step yielded this level's final key. Read the
        // prototype now, after any change made by the intervening loop body.
        cursor.object = heap.prototype(current)?;
    }
    let Some((slots, units)) = cursor.capacity(host, budget, heap).await? else {
        return Scan::begin(host, budget, heap, initial, current).await;
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let value = pin!(cursor.advance(host, budget, heap)).await?;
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
    let joined = state.shadows.resume(budget, heap).and_then(|shadows| {
        let question = Question {
            shadows,
            initial: state.initial,
            object: state.object,
            pending: state.pending,
        };
        KeyScope::start(shadows.keys(), budget, heap).map(|scope| (question, scope))
    });
    async move {
        let (question, mut scope) = joined?;
        let (budget, heap) = scope.parts();
        budget.charge_fuel(host, 1).await?;
        question.initial.check(heap)?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        let step = if result.is_err() {
            Ok(Complete(Throw(value)))
        } else {
            pin!(question.advance(host, budget, heap, value)).await
        };
        Resume::finish(scope, step)
    }
}
