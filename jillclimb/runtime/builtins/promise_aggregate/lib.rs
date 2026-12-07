//! Ordered Promise combinators. Guest callbacks own the private results.
//! Staging the output and the last callback's state together prevents a
//! failed reservation from consuming an element or exposing partial data.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Callbacks, Function};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_promise_elements::{Element, Group, Kind, Link};
use jillclimb_promise_objects::Functions;
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

/// Held by the iterator consumer until normal exhaustion. Abandoning
/// iteration leaves the group open, so late callbacks cannot complete it.
#[derive(Clone, Copy, Debug)]
pub struct Collector {
    kind: Kind,
    first: Option<ObjectId>,
}

impl Collector {
    pub const fn new(kind: Kind) -> Self {
        Self { kind, first: None }
    }

    pub async fn register<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        pair: Callbacks,
    ) -> Result<Callbacks, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let slots = if self.kind == Kind::AllSettled { 9 } else { 6 };
        pin!(heap.reserve(host, budget, slots, 10)).await?;
        self.append(host, budget, heap, pair)
    }

    fn append<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        pair: Callbacks,
    ) -> Result<Callbacks, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let head = if let Some(id) = self.first {
            let (head, group) = read_group(heap, id)?;
            if group.closed || group.kind != self.kind {
                return Err(Fault::InvalidState);
            }
            Some((head, group))
        } else {
            None
        };
        let mut batch = heap.batch();
        let mut functions = Functions::new(host, budget, &mut batch)?;
        let primary = functions.element(|id| match head {
            Some((head, group)) => Link::Following {
                first: head.id,
                previous: group.last,
            },
            None => Link::Head(Group {
                kind: self.kind,
                callback: self.callback(pair),
                last: id,
                closed: false,
            }),
        })?;
        let callbacks = match self.kind {
            Kind::All => Callbacks {
                resolve: primary,
                reject: pair.reject,
            },
            Kind::Any => Callbacks {
                resolve: pair.resolve,
                reject: primary,
            },
            Kind::AllSettled => Callbacks {
                resolve: primary,
                reject: functions.reaction(ObjectKind::PromiseFunction(
                    Function::RejectElement(primary),
                ))?,
            },
        };
        if let Some((mut head, mut group)) = head {
            group.last = primary;
            head.link = Link::Head(group);
            batch.commit_kind(
                host,
                budget,
                head.id,
                ObjectKind::PromiseFunction(Function::Element(head)),
            )?;
        } else {
            budget.check(host)?;
            batch.commit();
            self.first = Some(primary);
        }
        Ok(callbacks)
    }

    const fn callback(self, pair: Callbacks) -> ObjectId {
        match self.kind {
            Kind::All | Kind::AllSettled => pair.resolve,
            Kind::Any => pair.reject,
        }
    }

    /// Dropping the initial outstanding count at iterator exhaustion may
    /// produce a result immediately, even for a nonempty iterable.
    pub async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        pair: Callbacks,
    ) -> Result<Option<Delivery>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let output = if let Some(id) = self.first {
            let (mut head, mut group) = read_group(heap, id)?;
            if group.closed || group.kind != self.kind {
                return Err(Fault::InvalidState);
            }
            group.closed = true;
            head.link = Link::Head(group);
            Output::new(group, head)
        } else {
            Output {
                kind: self.kind,
                callback: self.callback(pair),
                chain: None,
            }
        };
        pin!(output.publish(host, budget, heap)).await
    }
}

/// A guest call to be scheduled on the VM's explicit stack.
#[derive(Debug)]
pub struct Delivery {
    pub callee: ObjectId,
    pub argument: ObjectId,
}

struct Output {
    kind: Kind,
    callback: ObjectId,
    chain: Option<Change>,
}

impl Output {
    const fn new(group: Group, item: Element) -> Self {
        Self {
            kind: group.kind,
            callback: group.callback,
            chain: Some(Change {
                last: group.last,
                item,
            }),
        }
    }

    async fn publish<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<Delivery>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut count = 0u32;
        if let Some(chain) = self.chain {
            let mut at = Some(chain.last);
            while let Some(id) = at {
                let item = chain.get(host, budget, heap, id)?;
                if item.result.is_none() {
                    heap.batch().commit_kind(
                        host,
                        budget,
                        chain.item.id,
                        ObjectKind::PromiseFunction(Function::Element(chain.item)),
                    )?;
                    return Ok(None);
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
                at = item.previous();
            }
        }
        let (slots, units) = self.storage(count)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let argument = self.materialize(host, budget, heap, count)?;
        Ok(Some(Delivery {
            callee: self.callback,
            argument,
        }))
    }

    /// Each index takes at most ten UTF-16 units and two slots. The
    /// `allSettled` records share five strings and add three slots apiece.
    fn storage<E>(&self, count: u32) -> Result<(usize, usize), Fault<E>> {
        let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let (per, base, text) = match self.kind {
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
        &self,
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
        if let Some(chain) = self.chain {
            let mut at = Some(chain.last);
            let mut remaining = count;
            while let Some(id) = at {
                let item = chain.get(host, budget, &batch, id)?;
                let value = match (self.kind, item.result) {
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
        let result = if self.kind == Kind::Any {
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
        if let Some(chain) = self.chain {
            batch.commit_kind(
                host,
                budget,
                chain.item.id,
                ObjectKind::PromiseFunction(Function::Element(chain.item)),
            )?;
        } else {
            budget.check(host)?;
            batch.commit();
        }
        Ok(result)
    }
}

/// One proposed update is sufficient for both iterator exhaustion and
/// individual callbacks. A reverse walk stops at the first pending item.
#[derive(Clone, Copy)]
struct Change {
    last: ObjectId,
    item: Element,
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
        let item = if id == self.item.id {
            self.item
        } else {
            read_element(heap, id)?
        };
        if item.first() != self.item.first()
            || (item.id != item.first() && item.previous().is_none())
        {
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
    id: ObjectId,
    secondary: bool,
    value: Value,
) -> Result<Option<Delivery>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut item = read_element(heap, id)?;
    if item.result.is_some() {
        return Ok(None);
    }
    let (_, group) = read_group(heap, item.first())?;
    if secondary && group.kind != Kind::AllSettled {
        return Err(Fault::InvalidState);
    }
    item.result = Some(if secondary || group.kind == Kind::Any {
        Err(value)
    } else {
        Ok(value)
    });
    if !group.closed {
        heap.batch().commit_kind(
            host,
            budget,
            item.id,
            ObjectKind::PromiseFunction(Function::Element(item)),
        )?;
        return Ok(None);
    }
    pin!(Output::new(group, item).publish(host, budget, heap)).await
}

fn read_element<H>(heap: &Heap<H>, id: ObjectId) -> Result<Element, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::PromiseFunction(Function::Element(item)) = heap.kind(id)?
        && item.id == id
    {
        return Ok(item);
    }
    Err(Fault::InvalidState)
}

fn read_group<H>(heap: &Heap<H>, id: ObjectId) -> Result<(Element, Group), Fault<H::Error>>
where
    H: HeapHost,
{
    let item = read_element(heap, id)?;
    if let Link::Head(group) = item.link {
        return Ok((item, group));
    }
    Err(Fault::InvalidState)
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
