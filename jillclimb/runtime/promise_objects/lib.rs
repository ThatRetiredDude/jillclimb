//! Promise creation and internal reactions shared by native methods and
//! async guest operations. Build objects in an unpublished heap batch.
#![no_std]

use core::pin::pin;

use jillclimb_environment::EvaluationTarget;
use jillclimb_heap::{Batch, FreshPromise, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::{
    Callbacks, JobHost, Jobs, Promise, Reactions, RealmTarget, Resolver, Settlement,
};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, RealmId, Value};

pub use jillclimb_function_realm::job_funded;
pub use jillclimb_heap::{PromiseFunctions as Functions, ReactionKind};

struct Selector<'a, H: HeapHost> {
    heap: &'a Heap<H>,
    last: Option<(RealmTarget, RealmId)>,
}

impl<H: HeapHost> jillclimb_jobs::RealmSelector<H> for Selector<'_, H> {
    async fn select(
        &mut self,
        host: &H,
        budget: &mut Budget,
        target: RealmTarget,
    ) -> Result<RealmId, Fault<H::Error>> {
        if let Some((prior, realm)) = self.last
            && prior == target
        {
            budget.charge_fuel(host, 1).await?;
            return Ok(realm);
        }
        let realm = pin!(job_funded(host, budget, self.heap, target)).await?;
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

    /// Reuse the result reserved by a deferred module. Otherwise create
    /// the top-level capability before running its body.
    pub async fn module<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        start: EvaluationTarget,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(promise) = start.into_promise(budget, heap.current_results(budget)?)? else {
            return pin!(Self::intrinsic(host, budget, heap)).await;
        };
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

/// A detached iterator disposal result. The key identifies the issuing
/// heap. Each use also checks the live phase after guest reentry.
#[derive(Clone, Copy, Debug)]
pub struct DisposalOutput(jillclimb_heap::DisposalKey);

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
        Ok(Self(heap.create_disposal(host, budget, proto)?))
    }

    pub const fn promise(self) -> ObjectId {
        self.0.promise()
    }

    pub fn check<H>(self, heap: &Heap<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_disposal(budget, self.0)
    }
}

/// Native async operations return their promise either at the first
/// suspension or on immediate completion. They retain its identity until
/// settlement, even after the caller has received the promise.
#[derive(Clone, Copy, Debug)]
pub struct AsyncOutput {
    callbacks: jillclimb_jobs::AwaitOutput,
    promise: ObjectId,
    returned: bool,
}

impl AsyncOutput {
    pub fn initial<H>(heap: &Heap<H>, cap: Capability) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        cap.check_intrinsic(heap)?;
        Ok(Self {
            callbacks: heap.await_output(cap.callbacks)?,
            promise: cap.promise,
            returned: false,
        })
    }

    /// A parked frame has already returned its promise.
    pub fn restore<H>(
        heap: &Heap<H>,
        owner: ObjectId,
        expected: Capability,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let callbacks = heap.parked_callbacks(owner)?;
        if heap.await_callbacks(callbacks)? != expected.callbacks {
            return Err(Fault::InvalidState);
        }
        expected.check_intrinsic(heap)?;
        Ok(Self {
            callbacks,
            promise: expected.promise,
            returned: true,
        })
    }

    pub fn gc_parked(mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result<Self> {
        if !self.returned {
            return Err(Fault::InvalidState);
        }
        self.callbacks.gc(gc)?;
        self.promise = gc.object(self.promise)?;
        Ok(self)
    }

    pub const fn callbacks(self) -> jillclimb_jobs::AwaitOutput {
        self.callbacks
    }

    pub fn take_output<H>(&mut self, heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.await_callbacks(self.callbacks)?;
        if self.returned {
            Ok(Value::Undefined)
        } else {
            self.returned = true;
            Ok(Value::Object(self.promise))
        }
    }

    /// Recover the resolving pair only on the heap that issued it. Another
    /// heap can have the same promise and both functions at identical indices.
    pub fn settlement<H>(
        self,
        heap: &Heap<H>,
    ) -> Result<(Capability, Option<ObjectId>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let cap = Capability {
            callbacks: heap.await_callbacks(self.callbacks)?,
            promise: self.promise,
        };
        cap.check_intrinsic(heap)?;
        Ok((
            cap,
            if self.returned {
                None
            } else {
                Some(cap.promise)
            },
        ))
    }
}

/// Build metadata and release both resolving functions with their delivery.
pub fn issue_callbacks<H>(
    host: &H,
    budget: &mut Budget,
    batch: Batch<'_, H>,
    jobs: &mut Jobs<H>,
    prepared: jillclimb_jobs::Issue,
) -> Result<Callbacks, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    let prototype = batch.intrinsic(Intrinsic::FunctionPrototype)?;
    batch.issue_callbacks(host, budget, jobs, prepared, Some(prototype))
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
    let object = heap.create_promise(host, budget, FreshPromise::Pending, Some(prototype))?;
    budget.check(host)?;
    Ok(Promise::new(object).1)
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
    let id = batch.create_promise(host, budget, FreshPromise::Completed(result), Some(proto))?;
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
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    heap.check_jobs(jobs, budget)?;
    let count = usize::try_from(promise.dormant(jobs).count()?).map_err(|_| Fault::Overflow)?;
    budget.check_charge(host, Resource::Jobs, count)?;
    let plan =
        pin!(
            heap.prepare_settlement_async(host, budget, jobs, (promise, pair), result, |heap| {
                Selector { heap, last: None }
            })
        )
        .await?;
    heap.settle_promise(host, budget, plan)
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
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    if source == output.promise() {
        return Err(Fault::InvalidState);
    }
    output.check(heap, budget)?;
    heap.check_jobs(jobs, budget)?;
    budget.check(host)?;
    pin!(jobs.reserve(host, budget)).await?;
    heap.queue_disposal(host, budget, jobs, source, output.0)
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
    heap.finish_disposal(host, budget, output.0, result)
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
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    batch.check_jobs(jobs, budget)?;
    let ObjectKind::Promise(promise) = batch.kind(source)? else {
        return Err(Fault::InvalidState);
    };
    let realm = if let Some(result) = promise.result() {
        budget.check_charge(host, Resource::Jobs, 1)?;
        let target = reactions.selected(result).realm_target(source);
        pin!(job_funded(host, budget, &batch, target)).await?
    } else {
        RealmId::PRIMARY
    };
    batch.commit_reaction(host, budget, jobs, source, reactions, realm)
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
