//! Promise creation and internal reactions shared by native methods and
//! async guest operations. Build objects in an unpublished heap batch.
#![no_std]
#![forbid(unsafe_code)]

use heap::{Batch, Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use jobs::{Callbacks, Function, JobHost, Jobs, Promise, Reactions, Resolver};
use policy::{Budget, Fault};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, StringId, Value};

/// The constructed object and its callable resolving functions.
#[derive(Clone, Copy, Debug)]
pub struct Capability {
    pub promise: ObjectId,
    pub callbacks: Callbacks,
}

/// Interning the names requires at most three slots and ten code units.
/// Each function takes three more slots for the function and its properties.
pub struct Functions<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    prototype: ObjectId,
    length: StringId,
    name: StringId,
    empty: StringId,
}

impl<'a, H: HeapHost> Functions<'a, H> {
    pub fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        Ok(Self {
            prototype: heap.intrinsic(Intrinsic::FunctionPrototype)?,
            length: heap.intern_str(host, budget, "length")?,
            name: heap.intern_str(host, budget, "name")?,
            empty: heap.intern_str(host, budget, "")?,
            host,
            budget,
            heap,
        })
    }

    pub fn callbacks(&mut self, pair: Resolver) -> Result<Callbacks, Fault<H::Error>> {
        Ok(Callbacks {
            resolve: self.function(Function::Resolve(pair))?,
            reject: self.function(Function::Reject(pair))?,
        })
    }

    fn function(&mut self, kind: Function) -> Result<ObjectId, Fault<H::Error>> {
        let id = self.heap.create_object(
            self.host,
            self.budget,
            ObjectKind::PromiseFunction(kind),
            Some(self.prototype),
        )?;
        for (key, value) in [
            (self.length, Value::Number(1.0)),
            (self.name, Value::String(self.empty)),
        ] {
            let descriptor = Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Data {
                    value,
                    writable: false,
                },
            };
            if !self.heap.define(
                self.host,
                self.budget,
                id,
                PropertyKey::String(key),
                descriptor.into(),
            )? {
                return Err(Fault::InvalidState);
            }
        }
        Ok(id)
    }
}

/// Stage a fresh promise in one reserved slot.
pub fn new_promise<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<Resolver, Fault<H::Error>>
where
    H: HeapHost,
{
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    let (promise, pair) = Promise::new(object);
    heap.set_kind(object, ObjectKind::Promise(promise))?;
    budget.check(host)?;
    Ok(pair)
}

/// Stage an intrinsic promise and callbacks in ten slots and ten code units.
pub fn new_capability<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<Capability, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::PromisePrototype)?;
    let pair = new_promise(host, budget, heap, prototype)?;
    Ok(Capability {
        promise: pair.promise(),
        callbacks: Functions::new(host, budget, heap)?.callbacks(pair)?,
    })
}

/// Commit a single `PerformPromiseThen` with any staged result capability
/// or handlers. The caller must first reserve one job slot.
pub fn attach<H>(
    host: &H,
    budget: &mut Budget,
    batch: Batch<'_, H>,
    jobs: &mut Jobs<H>,
    source: ObjectId,
    reactions: Reactions,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    let ObjectKind::Promise(mut promise) = batch.kind(source)? else {
        return Err(Fault::InvalidState);
    };
    if reactions.capability.is_none()
        && (reactions.fulfilled.is_none() || reactions.rejected.is_none())
    {
        return Err(Fault::InvalidState);
    }
    batch.commit_transition(host, budget, source, |budget| {
        jobs.then(host, budget, &mut promise, reactions)?;
        Ok(ObjectKind::Promise(promise))
    })
}

/// Stage the result of `Promise.withResolvers` in seven slots and twenty units.
pub fn with_resolvers<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cap: Capability,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let proto = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?;
    for (name, id) in [
        ("promise", cap.promise),
        ("resolve", cap.callbacks.resolve),
        ("reject", cap.callbacks.reject),
    ] {
        let key = heap.intern_str(host, budget, name)?;
        if !heap.define(
            host,
            budget,
            object,
            PropertyKey::String(key),
            Descriptor::data(Value::Object(id)).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(object)
}
