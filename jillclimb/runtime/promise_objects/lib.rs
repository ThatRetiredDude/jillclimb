//! Promise creation and internal reactions shared by native methods and
//! async guest operations. Build objects in an unpublished heap batch.
#![no_std]

use core::pin::pin;

use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{
    Callbacks, Capture, Function, JobHost, Jobs, Promise, Reactions, RealmTarget, Resolver,
    Settlement,
};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_promise_elements::{Element, Link};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, RealmId, StringId, Value};

pub use jillclimb_function_realm::job_funded;

struct Selector<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a Heap<H>,
    last: Option<(RealmTarget, RealmId)>,
}

impl<H: HeapHost> jillclimb_jobs::RealmSelector<H::Error> for Selector<'_, H> {
    async fn select(&mut self, target: RealmTarget) -> Result<RealmId, Fault<H::Error>> {
        if let Some((prior, realm)) = self.last
            && prior == target
        {
            self.budget.charge_fuel(self.host, 1).await?;
            return Ok(realm);
        }
        let realm = pin!(job_funded(self.host, self.budget, self.heap, target)).await?;
        self.last = Some((target, realm));
        Ok(realm)
    }
}

/// The constructed object and its callable resolving functions.
#[derive(Clone, Copy, Debug)]
pub struct Capability {
    pub promise: ObjectId,
    pub callbacks: Callbacks,
}

impl Capability {
    /// Check the private resolving pair on the heap about to invoke it.
    /// A capability contains handles, not proof of ownership on another heap.
    pub fn check_intrinsic<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if heap.original_pair(self.callbacks)?.promise() != self.promise {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Install callbacks on the private, still-open evaluation promise of
    /// a module whose dependencies have finished.
    pub async fn module<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        promise: ObjectId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let ObjectKind::Promise(mut state) = heap.kind(promise)? else {
            return Err(Fault::InvalidState);
        };
        let pair = Promise::new(promise).1;
        if !state.claim(pair) {
            return Err(Fault::InvalidState);
        }
        pin!(heap.reserve(host, budget, 9, 10)).await?;
        let mut batch = heap.batch();
        let callbacks = Functions::new(host, budget, &mut batch)?.callbacks(pair)?;
        budget.check(host)?;
        batch.commit();
        Ok(Self { promise, callbacks })
    }

    /// Reserve and publish an intrinsic promise and both resolving
    /// functions together when no other objects need staging.
    pub async fn intrinsic<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        pin!(heap.reserve(host, budget, 10, 10)).await?;
        let mut batch = heap.batch();
        let cap = new_capability(host, budget, &mut batch)?;
        budget.check(host)?;
        batch.commit();
        Ok(cap)
    }
}

/// An unpublished iterator disposal result. Its ID is a handle, not
/// evidence of ownership: each use checks the phase on the current heap.
#[derive(Clone, Copy, Debug)]
pub struct DisposalOutput(ObjectId);

impl DisposalOutput {
    pub async fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let proto = heap.intrinsic(Intrinsic::PromisePrototype)?;
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let mut batch = heap.batch();
        let id = batch.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?;
        batch.set_kind(id, ObjectKind::Promise(Promise::unpublished_disposal(id)))?;
        budget.check(host)?;
        batch.commit();
        Ok(Self(id))
    }

    pub const fn promise(self) -> ObjectId {
        self.0
    }
}

/// Native async operations return their promise either at the first
/// suspension or on immediate completion. They retain its identity until
/// settlement, even after the caller has received the promise.
#[derive(Clone, Copy, Debug)]
pub enum AsyncOutput {
    Initial(Capability),
    Returned(Capability),
}

impl AsyncOutput {
    pub const fn capability(self) -> Capability {
        match self {
            Self::Initial(cap) | Self::Returned(cap) => cap,
        }
    }

    pub const fn output(self) -> Option<ObjectId> {
        match self {
            Self::Initial(cap) => Some(cap.promise),
            Self::Returned(_) => None,
        }
    }

    pub const fn take_output(&mut self) -> Value {
        match *self {
            Self::Initial(cap) => {
                *self = Self::Returned(cap);
                Value::Object(cap.promise)
            }
            Self::Returned(_) => Value::Undefined,
        }
    }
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

    /// Create a callback to receive the two functions provided by a
    /// guest constructor during `NewPromiseCapability`.
    pub fn executor(&mut self) -> Result<ObjectId, Fault<H::Error>> {
        self.captured(2, |id| Function::Executor {
            id,
            capture: Capture::Empty,
        })
    }

    /// Stage an anonymous element function that refers to its own
    /// one-shot state. Metadata is shared with the resolving functions.
    pub fn element(
        &mut self,
        link: impl FnOnce(ObjectId) -> Link,
    ) -> Result<ObjectId, Fault<H::Error>> {
        self.captured(1, |id| Function::Element(Element::new(id, link(id))))
    }

    fn captured(
        &mut self,
        length: u8,
        make: impl FnOnce(ObjectId) -> Function,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let id = self.heap.create_object(
            self.host,
            self.budget,
            ObjectKind::Ordinary,
            Some(self.prototype),
        )?;
        self.heap
            .set_kind(id, ObjectKind::PromiseFunction(make(id)))?;
        self.metadata(id, length)?;
        Ok(id)
    }

    /// Make both cleanup callbacks for a dynamic call to `then`.
    pub fn finally(
        &mut self,
        ctor: ObjectId,
        callback: ObjectId,
    ) -> Result<[ObjectId; 2], Fault<H::Error>> {
        let mut make = |rejected| {
            self.function(Function::Finally {
                ctor,
                callback,
                rejected,
            })
        };
        Ok([make(false)?, make(true)?])
    }

    /// A zero-argument callback reinstates the original completion.
    pub fn thunk(&mut self, outcome: Settlement) -> Result<ObjectId, Fault<H::Error>> {
        self.function(Function::Thunk(outcome))
    }

    fn function(&mut self, kind: Function) -> Result<ObjectId, Fault<H::Error>> {
        let length = u8::from(!matches!(kind, Function::Thunk(_)));
        self.create(ObjectKind::PromiseFunction(kind), length)
    }

    /// Stage a callable native reaction with length one and an empty name.
    pub fn reaction(&mut self, kind: ObjectKind) -> Result<ObjectId, Fault<H::Error>> {
        if !kind.is_callable() {
            return Err(Fault::InvalidState);
        }
        // Complete ordinary metadata before hiding either await handler.
        let id = self.create(ObjectKind::Ordinary, 1)?;
        self.heap.set_kind(id, kind)?;
        Ok(id)
    }

    fn create(&mut self, kind: ObjectKind, length: u8) -> Result<ObjectId, Fault<H::Error>> {
        let id = self
            .heap
            .create_object(self.host, self.budget, kind, Some(self.prototype))?;
        self.metadata(id, length)?;
        Ok(id)
    }

    fn metadata(&mut self, id: ObjectId, length: u8) -> Result<(), Fault<H::Error>> {
        for (key, value) in [
            (self.length, Value::Number(f64::from(length))),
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
        Ok(())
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

/// Return a settled intrinsic promise for a synchronous disposal method.
/// Its successful return value is discarded without looking up `then`.
pub async fn completed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    result: Result<(), Value>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Err(reason) = result {
        heap.check_value(reason)?;
    }
    let proto = heap.intrinsic(Intrinsic::PromisePrototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let mut batch = heap.batch();
    let id = batch.create_object(host, budget, ObjectKind::Ordinary, Some(proto))?;
    batch.set_kind(id, ObjectKind::Promise(Promise::completed(id, result)))?;
    budget.check(host)?;
    batch.commit();
    Ok(id)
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

/// The heap and source promise are stable until commit. Cache repeated
/// handlers only within this selection: a proxy can be revoked between
/// settlements, and an internal handler belongs to exactly one source.
pub async fn settle<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    promise: Promise,
    pair: Resolver,
    result: Settlement,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    let count = usize::try_from(promise.dormant().count()).map_err(|_| Fault::Overflow)?;
    budget.check_charge(host, Resource::Jobs, count)?;
    let source = pair.promise();
    let selector = Selector {
        host,
        budget,
        heap,
        last: None,
    };
    let plan = pin!(jobs.prepare_settlement_async(promise, pair, result, selector)).await?;
    heap.transition(host, budget, source, |budget| {
        Ok(ObjectKind::Promise(plan.commit(host, budget)?))
    })
}

/// The result belongs to this reaction, not a guest-selected species.
/// Capture the result realm for a ready job; a dormant reaction derives
/// the same realm when its source settles.
pub async fn await_disposal<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    source: ObjectId,
    output: DisposalOutput,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    if source == output.promise() {
        return Err(Fault::InvalidState);
    }
    let realm = heap.realm_of(output.promise())?;
    pin!(jobs.reserve(host, budget)).await?;
    heap.transition_promises(
        host,
        budget,
        source,
        output.promise(),
        |budget, promise, result| {
            let reaction = result
                .await_disposal(source, output.promise())
                .ok_or(Fault::InvalidState)?;
            jobs.then(host, budget, promise, reaction, realm)
        },
    )
}

/// A missing return method or an abrupt completion settles the still
/// unpublished result immediately. No fulfillment can be a thenable.
pub fn finish_disposal<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    output: DisposalOutput,
    result: Result<(), Value>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let id = output.promise();
    let ObjectKind::Promise(promise) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    if promise != Promise::unpublished_disposal(id) {
        return Err(Fault::InvalidState);
    }
    if let Err(reason) = result {
        heap.check_value(reason)?;
    }
    heap.transition(host, budget, id, |_| {
        Ok(ObjectKind::Promise(Promise::completed(id, result)))
    })
}

/// Commit a single `PerformPromiseThen` with any staged result capability
/// or handlers. The caller must first reserve one job slot.
pub async fn attach<H>(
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
    let realm = if let Some(result) = promise.result() {
        budget.check_charge(host, Resource::Jobs, 1)?;
        let target = reactions.selected(result).realm_target(source);
        pin!(job_funded(host, budget, &batch, target)).await?
    } else {
        RealmId::PRIMARY
    };
    batch.commit_transition(host, budget, source, |budget| {
        jobs.then(host, budget, &mut promise, reactions, realm)?;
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

/// Record the constructor's arguments once. A second call is a guest
/// error unless both stored arguments are still undefined.
pub fn capture<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    resolve: Value,
    reject: Value,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let ObjectKind::PromiseFunction(Function::Executor { id: owner, capture }) = heap.kind(id)?
    else {
        return Err(Fault::InvalidState);
    };
    if id != owner {
        return Err(Fault::InvalidState);
    }
    if capture != Capture::Empty {
        return Ok(false);
    }
    let capture = match (resolve, reject) {
        (Value::Undefined, Value::Undefined) => return Ok(true),
        (Value::Object(resolve), Value::Object(reject))
            if heap.kind(resolve)?.is_callable() && heap.kind(reject)?.is_callable() =>
        {
            Capture::Ready(Callbacks { resolve, reject })
        }
        _ => Capture::Invalid,
    };
    heap.transition(host, budget, id, |_| {
        Ok(ObjectKind::PromiseFunction(Function::Executor {
            id,
            capture,
        }))
    })?;
    Ok(true)
}
