//! Atomic waits, embedder-polled timeouts and FIFO notifications in a single agent.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_atomics::Address;
use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{Deadline, Function, Promise, Waiter};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

pub enum Outcome {
    NotEqual,
    TimedOut,
    Pending(Address, f64),
}

impl Outcome {
    /// The result object, promise and resolving functions enter the
    /// append-only heap together. Nothing is registered on cancellation.
    pub async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let pending = matches!(self, Self::Pending(..));
        let mut scheduled = budget.reserve(host, Resource::Jobs, 0)?;
        let deadline = if let Self::Pending(_, delay) = self
            && delay.is_finite()
        {
            if delay <= 0.0 {
                return Err(Fault::InvalidState);
            }
            scheduled.grow(host, 1)?;
            let now = pin!(jillclimb_date_builtin::now(host, &mut scheduled))
                .await?
                .as_millis();
            // Pad a fractional delay up to the next whole millisecond.
            // Add as integers so even subnormal delays at a large epoch
            // cannot round down. Overflow is beyond every valid clock.
            let duration = jillclimb_binary::to_integer_saturating(jillclimb_math::ceil(delay));
            let at = now.saturating_add(duration);
            Some(Deadline::from_millis(at).unwrap_or(Deadline::BEYOND_CLOCK))
        } else {
            None
        };
        let budget = &mut *scheduled;
        // One object, two names and two data properties, plus either
        // a short string or a capability (ten slots and ten code units).
        let (slots, units) = if pending { (15, 20) } else { (6, 19) };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let value = match self {
            Self::NotEqual => Value::String(batch.intern_str(host, budget, "not-equal")?),
            Self::TimedOut => Value::String(batch.intern_str(host, budget, "timed-out")?),
            Self::Pending(address, _) => {
                let cap = jillclimb_promise_objects::new_capability(host, budget, &mut batch)?;
                let waiter = Waiter {
                    buffer: address.buffer,
                    byte_offset: address.byte_offset,
                    resolve: cap.callbacks.resolve,
                    deadline,
                };
                let promise = Promise::waiting(cap.promise, waiter).ok_or(Fault::InvalidState)?;
                batch.set_kind(cap.promise, ObjectKind::Promise(promise))?;
                Value::Object(cap.promise)
            }
        };
        let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
        let object = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
        for (name, data) in [("async", Value::Boolean(pending)), ("value", value)] {
            let key = PropertyKey::String(batch.intern_str(host, budget, name)?);
            if !batch.define(host, budget, object, key, Descriptor::data(data).into())? {
                return Err(Fault::InvalidState);
            }
        }
        budget.check(host)?;
        batch.commit();
        scheduled.keep();
        Ok(Value::Object(object))
    }
}

/// Promise creation order is FIFO order. Capture the upper bound after
/// all argument effects. Each resolver is called with a primitive, so
/// no guest code runs between selecting it and enqueueing its reactions.
#[derive(Clone, Copy, Debug)]
pub struct Notify {
    address: Address,
    next: u32,
    end: u32,
    count: u32,
    limit: u32,
    message: Option<StringId>,
}

impl Notify {
    pub fn new<H>(heap: &Heap<H>, address: Address, limit: u32) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let end = heap.slot_count()?;
        let next = address
            .buffer
            .index()
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if next > end {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            address,
            next,
            end,
            count: 0,
            limit,
            message: None,
        })
    }

    pub async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        while self.count < self.limit && self.next < self.end {
            budget.charge(host, Resource::Fuel, 1)?;
            let index = self.next;
            self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
            let Some(ObjectKind::Promise(promise)) = heap.object_at(index)? else {
                continue;
            };
            let Some(waiter) = promise.waiter() else {
                continue;
            };
            if waiter.buffer != self.address.buffer
                || waiter.byte_offset != self.address.byte_offset
            {
                continue;
            }
            let message = if let Some(id) = self.message {
                id
            } else {
                pin!(heap.reserve(host, budget, 1, 2)).await?;
                let id = heap.intern_str(host, budget, "ok")?;
                self.message = Some(id);
                id
            };
            self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
            let callee = wake(host, budget, heap, ObjectId::new(index))?;
            return Ok(CallStep::Call {
                callee,
                receiver: Value::Undefined,
                args: Arguments::One(Value::String(message)),
                resume: self,
            });
        }
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
            f64::from(self.count),
        ))))
    }
}

/// The next atomic timeout, without changing a guest object.
pub enum NextTimeout {
    Idle,
    PendingAt(i64),
    Due(ObjectId),
}

/// The oldest registration wins ties across the whole realm. Clock
/// queries occur only on the embedder's explicit poll of a live timer.
pub async fn poll<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
) -> Result<NextTimeout, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if budget.used(Resource::Jobs) == 0 {
        return Ok(NextTimeout::Idle);
    }
    let mut next = None;
    for slot in 0..heap.slot_count()? {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(ObjectKind::Promise(promise)) = heap.object_at(slot)? else {
            continue;
        };
        let Some(deadline) = promise.waiter().and_then(|waiter| waiter.deadline) else {
            continue;
        };
        if next.is_none_or(|(at, _)| deadline < at) {
            next = Some((deadline, slot));
        }
    }
    let Some((at, slot)) = next else {
        budget.check(host)?;
        return Ok(NextTimeout::Idle);
    };
    let now = pin!(jillclimb_date_builtin::now(host, budget)).await?;
    if now.as_millis() < at.as_millis() {
        Ok(NextTimeout::PendingAt(at.as_millis()))
    } else {
        Ok(NextTimeout::Due(ObjectId::new(slot)))
    }
}

/// Release a single pending registration. The caller holds the realm
/// lease and invokes this intrinsic resolver with a primitive immediately.
/// The resolver cannot call guest code or assimilate a thenable.
pub fn wake<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::Promise(mut promise) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    let waiter = promise.waiter().ok_or(Fault::InvalidState)?;
    let ObjectKind::PromiseFunction(Function::Resolve(pair)) = heap.kind(waiter.resolve)? else {
        return Err(Fault::InvalidState);
    };
    if pair != Promise::new(id).1 {
        return Err(Fault::InvalidState);
    }
    heap.transition(host, budget, id, |budget| {
        promise.wake(budget, pair)?;
        Ok(ObjectKind::Promise(promise))
    })?;
    Ok(waiter.resolve)
}
