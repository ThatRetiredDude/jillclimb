//! Ordered Promise combinators. Guest callbacks own the private results.
//! Staging the output and the last callback's state together prevents a
//! failed reservation from consuming an element or exposing partial data.
#![no_std]

use core::pin::pin;

use jillclimb_heap::{Batch, ElementStep, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::Callbacks;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_promise_elements::{ClosedGroup, Element, Kind};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

/// Held by the iterator consumer until normal exhaustion. Abandoning
/// iteration leaves the group open, so late callbacks cannot complete it.
#[derive(Clone, Copy, Debug)]
pub struct Collector {
    owner: PendingGetter<()>,
    kind: Kind,
    first: Option<ObjectId>,
    callbacks: Callbacks,
}

impl Collector {
    pub fn new<H>(
        heap: &mut Heap<H>,
        kind: Kind,
        callbacks: Callbacks,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self {
            owner: heap.suspend_getter(())?,
            kind,
            first: None,
            callbacks,
        })
    }

    pub const fn callbacks(&self) -> Callbacks {
        self.callbacks
    }

    pub async fn register<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Callbacks, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        self.owner.enter(heap)?;
        let slots = if self.kind == Kind::AllSettled { 9 } else { 6 };
        pin!(heap.reserve(host, budget, slots, 10)).await?;
        self.append(host, budget, heap)
    }

    fn append<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Callbacks, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(id) = self.first {
            heap.promise_element(id)?
                .open(self.kind, self.callback())
                .map_err(Fault::widen)?;
        }
        let (primary, callbacks) =
            heap.batch()
                .commit_handlers(host, budget, self.first, self.callbacks, self.kind)?;
        self.first.get_or_insert(primary);
        Ok(callbacks)
    }

    const fn callback(&self) -> ObjectId {
        match self.kind {
            Kind::All | Kind::AllSettled => self.callbacks.resolve,
            Kind::Any => self.callbacks.reject,
        }
    }

    /// Dropping the initial outstanding count at iterator exhaustion may
    /// produce a result immediately, even for a nonempty iterable.
    pub async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<Delivery>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        self.owner.enter(heap)?;
        let output = if let Some(id) = self.first {
            let head = heap.suspend_getter(id)?;
            let (step, group) = heap.close_elements(head, self.kind, self.callback())?;
            Output::new(group, step)
        } else {
            Output::Empty {
                kind: self.kind,
                callback: self.callback(),
            }
        };
        let Some(pending) = output.prepare(host, budget, heap)? else {
            return Ok(None);
        };
        let (slots, units) = pending.output.storage(pending.count)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        Ok(Some(pending.deliver(host, budget, heap)?))
    }
}

/// A guest call to be scheduled on the VM's explicit stack.
#[derive(Debug)]
pub struct Delivery {
    pub callee: ObjectId,
    pub argument: ObjectId,
}

enum Output {
    Empty { kind: Kind, callback: ObjectId },
    Chain(Change),
}

impl Output {
    const fn new(closed: ClosedGroup, step: ElementStep) -> Self {
        Self::Chain(Change { closed, step })
    }

    const fn kind(&self) -> Kind {
        match self {
            Self::Empty { kind, .. } => *kind,
            Self::Chain(chain) => chain.closed.group().kind(),
        }
    }

    const fn callback(&self) -> ObjectId {
        match self {
            Self::Empty { callback, .. } => *callback,
            Self::Chain(chain) => chain.closed.group().callback(),
        }
    }

    fn prepare<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<Pending>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut count = 0u32;
        if let Self::Chain(chain) = &self {
            let mut at = Some(chain.closed.group().last());
            while let Some(id) = at {
                let item = chain.get(host, budget, heap, id)?;
                if item.result().is_none() {
                    self.commit(host, budget, heap.batch())?;
                    return Ok(None);
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
                at = item.previous();
            }
        }
        Ok(Some(Pending {
            output: self,
            count,
        }))
    }

    /// Each index takes at most ten UTF-16 units and two slots. The
    /// `allSettled` records share five strings and add three slots apiece.
    fn storage<E>(&self, count: u32) -> Result<(usize, usize), Fault<E>> {
        let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let (per, base, text) = match self.kind() {
            Kind::AllSettled if count != 0 => (5, 6, 34),
            Kind::Any => (2, 4, 6),
            Kind::All | Kind::AllSettled => (2, 1, 0),
        };
        let slots = count
            .checked_mul(per)
            .and_then(|n| n.checked_add(base))
            .ok_or(Fault::Overflow)?;
        let units = count
            .checked_mul(10)
            .and_then(|n| n.checked_add(text))
            .ok_or(Fault::Overflow)?;
        Ok((slots, units))
    }

    fn materialize<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        count: u32,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let proto = batch.intrinsic(Intrinsic::ArrayPrototype)?;
        let array = batch.create_object(
            host,
            budget,
            ObjectKind::Array {
                length: count,
                writable: true,
            },
            Some(proto),
        )?;
        if let Self::Chain(chain) = &self {
            let mut at = Some(chain.closed.group().last());
            let mut remaining = count;
            while let Some(id) = at {
                let item = chain.get(host, budget, &batch, id)?;
                let value = match (self.kind(), item.result()) {
                    (Kind::All, Some(Ok(value))) | (Kind::Any, Some(Err(value))) => value,
                    (Kind::AllSettled, Some(result)) => {
                        Value::Object(record(host, budget, &mut batch, result)?)
                    }
                    _ => return Err(Fault::InvalidState),
                };
                remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
                let key = batch.intern_index(host, budget, remaining)?;
                define(
                    host,
                    budget,
                    &mut batch,
                    array,
                    key,
                    Descriptor::data(value),
                )?;
                at = item.previous();
            }
            if remaining != 0 {
                return Err(Fault::InvalidState);
            }
        }
        let result = if self.kind() == Kind::Any {
            let proto = batch.intrinsic(Intrinsic::AggregateErrorPrototype)?;
            let object = batch.create_object(host, budget, ObjectKind::Error, Some(proto))?;
            let key = batch.intern_str(host, budget, "errors")?;
            let descriptor = Descriptor {
                enumerable: false,
                ..Descriptor::data(Value::Object(array))
            };
            define(host, budget, &mut batch, object, key, descriptor)?;
            object
        } else {
            array
        };
        self.commit(host, budget, batch)?;
        Ok(result)
    }

    fn commit<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: Batch<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Chain(chain) => batch.commit_element(host, budget, chain.step),
            Self::Empty { .. } => {
                budget.check(host)?;
                batch.commit();
                Ok(())
            }
        }
    }
}

/// Carry the checked element and extent through the allocation wait once.
struct Pending {
    output: Output,
    count: u32,
}

impl Pending {
    fn deliver<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Delivery, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let callee = self.output.callback();
        let argument = self.output.materialize(host, budget, heap, self.count)?;
        Ok(Delivery { callee, argument })
    }
}

/// One proposed update is sufficient for both iterator exhaustion and
/// individual callbacks. A reverse walk stops at the first pending item.
struct Change {
    closed: ClosedGroup,
    step: ElementStep,
}

impl Change {
    fn get<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
    ) -> Result<Element, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let item = if id == self.step.next().id() {
            self.step.next()
        } else {
            heap.promise_element(id)?
        };
        if item.first() != self.step.next().first() {
            return Err(Fault::InvalidState);
        }
        Ok(item)
    }
}

/// Invoke a primary element callback or its paired rejection callback.
/// Re-read the owner so the two functions share a single one-shot result.
pub async fn settle<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    callee: PendingGetter<ObjectId>,
    value: Value,
) -> Result<Option<Delivery>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    let Some(step) = heap.capture_element(callee, value)? else {
        return Ok(None);
    };
    let Some(closed) = step.closed() else {
        heap.batch().commit_element(host, budget, step)?;
        return Ok(None);
    };
    let Some(pending) = Output::new(closed, step).prepare(host, budget, heap)? else {
        return Ok(None);
    };
    let (slots, units) = pending.output.storage(pending.count)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    Ok(Some(pending.deliver(host, budget, heap)?))
}

fn record<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    result: Result<Value, Value>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let proto = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?;
    let (status, name, value) = match result {
        Ok(value) => ("fulfilled", "value", value),
        Err(reason) => ("rejected", "reason", reason),
    };
    let status = Value::String(heap.intern_str(host, budget, status)?);
    for (name, value) in [("status", status), (name, value)] {
        let key = heap.intern_str(host, budget, name)?;
        define(host, budget, heap, object, key, Descriptor::data(value))?;
    }
    Ok(object)
}

fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: StringId,
    descriptor: Descriptor,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    if heap.define(
        host,
        budget,
        object,
        PropertyKey::String(key),
        descriptor.into(),
    )? {
        Ok(())
    } else {
        Err(Fault::InvalidState)
    }
}
