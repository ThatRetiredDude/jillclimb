//! Infinite asynchronous waits and FIFO notifications within a single agent.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use atomics::Address;
use call::{Arguments, BuiltinStep, CallStep};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use jobs::{Function, Promise, Waiter};
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, StringId, Value};

pub enum Outcome {
    NotEqual,
    TimedOut,
    Pending(Address),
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
        let pending = matches!(self, Self::Pending(_));
        // One object, two names and two data properties, plus either
        // a short string or a capability (ten slots and ten code units).
        let (slots, units) = if pending { (15, 20) } else { (6, 19) };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let value = match self {
            Self::NotEqual => Value::String(batch.intern_str(host, budget, "not-equal")?),
            Self::TimedOut => Value::String(batch.intern_str(host, budget, "timed-out")?),
            Self::Pending(address) => {
                let cap = promise_objects::new_capability(host, budget, &mut batch)?;
                let waiter = Waiter {
                    buffer: address.buffer,
                    byte_offset: address.byte_offset,
                    resolve: cap.callbacks.resolve,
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
            // Never route a wake through an arbitrary guest callable.
            let expected = Promise::new(ObjectId::new(index)).1;
            let ObjectKind::PromiseFunction(Function::Resolve(pair)) = heap.kind(waiter.resolve)?
            else {
                return Err(Fault::InvalidState);
            };
            if pair != expected {
                return Err(Fault::InvalidState);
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
            return Ok(CallStep::Call {
                callee: waiter.resolve,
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
