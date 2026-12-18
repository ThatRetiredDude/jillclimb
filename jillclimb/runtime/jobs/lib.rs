//! Promise internal slots and the realm's FIFO of Promise jobs (ECMA-262 §27.5).
//! All guest calls, including property accessors, run on the VM stack.
#![no_std]

use core::future::Future;
use core::num::NonZeroU64;
use core::pin::pin;

use jillclimb_date::Time;
use jillclimb_gc::{Gc, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::ScriptOrModule;
use jillclimb_promise_elements::Element;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ModuleName, ObjectId, RealmId, Value};

const DISPOSING: u8 = 9;

pub trait JobHost: Host {
    type JobBuffer: AsRef<[JobSlot]> + AsMut<[JobSlot]> + Send + Sync;

    fn job_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::JobBuffer, Self::Error>> + Send;
}

/// Borrow the resolver through a complete callback walk. Its future
/// must stay transferable with the rest of the interpreter.
pub trait RealmSelector<E> {
    fn select(
        &mut self,
        target: RealmTarget,
    ) -> impl Future<Output = Result<RealmId, Fault<E>>> + Send;
}

/// Reactions waiting for a promise and ready jobs share one arena. The
/// promise owns a list of dormant reactions. Settlement appends the whole
/// list to the FIFO after checking the job quota, without allocation.
/// Async generators keep separate FIFOs of requests in the same storage.
pub struct Jobs<H: JobHost> {
    slots: Storage<H::JobBuffer>,
    free: Option<u32>,
    ready: List,
    pending: Option<List>,
}

impl<H: JobHost> Jobs<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            free: None,
            ready: List::EMPTY,
            pending: None,
        }
    }

    pub const fn ready(&self) -> u32 {
        self.ready.count
    }

    /// During dispatch, hold new reactions until the issuing script is
    /// retained. The outer scheduler has no script and needs no capture.
    pub const fn capture(&mut self) -> Result<Capturing<'_, H>, Fault<H::Error>> {
        if self.pending.is_some() {
            return Err(Fault::InvalidState);
        }
        self.pending = Some(List::EMPTY);
        Ok(Capturing(self))
    }

    pub fn needs_source(&self) -> bool {
        self.pending.is_some_and(|jobs| jobs.count != 0)
    }

    pub async fn publish(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: Option<ScriptOrModule>,
    ) -> Result<(), Fault<H::Error>> {
        let pending = self.pending.ok_or(Fault::InvalidState)?;
        if pending.count == 0 {
            return Err(Fault::InvalidState);
        }
        let slots = self.slots.write()?;
        let mut list = pending;
        while list.count != 0 {
            budget.charge_fuel(host, 1).await?;
            let slot = slots.get_mut(index(list.first)?).ok_or(Fault::Capacity)?;
            let Some(Payload::Job(queued)) = &mut slot.payload else {
                return Err(Fault::InvalidState);
            };
            queued.context.source = source;
            list = list.rest(slot.next).ok_or(Fault::InvalidState)?;
        }
        self.ready.append(slots, pending)?;
        self.pending = Some(List::EMPTY);
        Ok(())
    }

    /// The charged extent also determines snapshot size and future growth.
    pub const fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    pub const fn ready_jobs(&self) -> Ready {
        Ready(Records(self.ready))
    }

    pub const fn gc_len(&self) -> jillclimb_gc::Result<usize> {
        Ok(self.capacity())
    }

    /// Only runnable jobs are roots. Dormant lists belong to promises
    /// and pending generator requests belong to the generator.
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if let Some(pending) = &mut self.pending {
            pending.gc(gc)?;
        }
        self.ready.gc(gc)
    }

    pub fn gc_trace(&mut self, id: u32, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        self.slots
            .write()?
            .get_mut(index(id)?)
            .ok_or(Fault::Capacity)?
            .gc(gc)
    }

    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> jillclimb_gc::Result {
        self.gc_roots(gc)?;
        let slots = self.slots.write()?;
        let mut len = 0usize;
        for old in 0..slots.len() {
            gc.check()?;
            let id = u32::try_from(old).map_err(|_| Fault::Overflow)?;
            let mut slot = *slots.get(old).ok_or(Fault::Capacity)?;
            if gc.mapped(Space::Job, id)?.is_some() {
                slot.gc(gc)?;
                *slots.get_mut(len).ok_or(Fault::Capacity)? = slot;
                len = len.checked_add(1).ok_or(Fault::Overflow)?;
            } else if matches!(slot.payload, Some(Payload::Request(..))) {
                budget.release(Resource::Jobs, 1)?;
            }
        }
        self.free = None;
        for i in (len..slots.len()).rev() {
            gc.check()?;
            *slots.get_mut(i).ok_or(Fault::Capacity)? = JobSlot {
                payload: None,
                next: self.free,
            };
            self.free = Some(u32::try_from(i).map_err(|_| Fault::Overflow)?);
        }
        Ok(())
    }

    /// Check forward references in ready and dormant jobs, charging
    /// every visited slot including spare capacity.
    pub fn check_snapshot<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        check: impl Fn(&mut Decoder<'_, H, R>, Job) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        for slot in self.slots.read()? {
            input.check()?;
            if let Some(Payload::Job(queued)) = slot.payload {
                check(input, queued.job)?;
            }
        }
        Ok(())
    }

    /// Ensure space for a reaction or a thenable. No promise borrow is needed
    /// during suspension. Both buffers count against peak memory during growth.
    pub async fn reserve(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        if self.free.is_some() {
            return Ok(());
        }
        let old = self.capacity();
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let required = old.checked_add(1).ok_or(Fault::Overflow)?;
        let count = budget.growth::<JobSlot, H::Error>(old, required, bound)?;
        let old_bytes = old
            .checked_mul(size_of::<JobSlot>())
            .ok_or(Fault::Overflow)?;
        budget.charge_fuel(host, count).await?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, count, || host.job_buffer(count))).await?;
        let mut replacement = Storage::accepted(buffer, count);
        let slots = replacement.write()?;
        for (out, slot) in slots.iter_mut().zip(self.slots.read()?) {
            memory.check(host)?;
            *out = *slot;
        }
        let free = initialize_free(host, &mut memory, slots, old)?;
        memory.check(host)?;
        memory.release(Resource::MemoryBytes, old_bytes)?;
        self.slots = replacement;
        self.free = free;
        memory.keep();
        // Dropping the old host buffer can request cancellation.
        budget.check(host)
    }

    /// `PerformPromiseThen`. Non-callable guest handlers are represented by None.
    pub fn then(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        reactions: Reactions,
        realm: RealmId,
    ) -> Result<(), Fault<H::Error>> {
        let job = Job::Reaction {
            promise: promise.pair.promise,
            reactions,
        };
        self.attach(
            host,
            budget,
            promise,
            Queued {
                job,
                context: JobContext {
                    realm,
                    source: None,
                },
            },
        )
    }

    fn attach(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: &mut Promise,
        job: Queued,
    ) -> Result<(), Fault<H::Error>> {
        let (list, handled) = source.state.reactions();
        self.insert(host, budget, job, list)?;
        *handled = true;
        Ok(())
    }

    /// Stage the job realm only when the outcome is known. These fields
    /// are private scratch while the reactions are dormant. A failed or
    /// dropped preparation publishes no jobs. A retry replaces every field.
    pub fn prepare_settlement(
        &mut self,
        promise: Promise,
        pair: Resolver,
        result: Settlement,
        mut select: impl FnMut(RealmTarget) -> Result<RealmId, Fault<H::Error>>,
    ) -> Result<SettlementPlan<'_, H>, Fault<H::Error>> {
        let mut list = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        if list.count != 0 {
            let slots = self.slots.write()?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            while list.count != 0 {
                let (queued, target) = list.selection(slots, pair.promise, result)?;
                queued.stage(select(target)?)?;
            }
        }
        Ok(SettlementPlan {
            jobs: self,
            promise,
            result,
        })
    }

    /// The asynchronous selector can park on a single reaction or in
    /// the middle of a callback chain. No queue links change until commit.
    pub async fn prepare_settlement_async(
        &mut self,
        promise: Promise,
        pair: Resolver,
        result: Settlement,
        mut selector: impl RealmSelector<H::Error> + Send,
    ) -> Result<SettlementPlan<'_, H>, Fault<H::Error>> {
        let mut list = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        if list.count != 0 {
            let slots = self.slots.write()?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            while list.count != 0 {
                let (queued, target) = list.selection(slots, pair.promise, result)?;
                queued.stage(pin!(selector.select(target)).await?)?;
            }
        }
        Ok(SettlementPlan {
            jobs: self,
            promise,
            result,
        })
    }

    /// Capture the callable obtained by the synchronous Get(then). Only the
    /// job gets the next pair, so stale callbacks cannot win during adoption.
    pub fn adopt(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        pair: Resolver,
        thenable: ObjectId,
        then: Callback,
    ) -> Result<(), Fault<H::Error>> {
        let reactions = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        if pair.promise == thenable {
            return Err(Fault::InvalidState);
        }
        let round = pair.round.checked_add(1).ok_or(Fault::Overflow)?;
        let resolver = Resolver {
            promise: pair.promise,
            round,
        };
        self.insert(
            host,
            budget,
            Queued {
                job: Job::Thenable {
                    resolver,
                    thenable,
                    then: then.function,
                },
                context: JobContext {
                    realm: then.realm,
                    source: None,
                },
            },
            None,
        )?;
        promise.pair = resolver;
        promise.state = State::Pending {
            reactions,
            phase: Phase::Queued(Owner::Thenable),
            handled: promise.handled(),
        };
        Ok(())
    }

    /// Transfer a fresh, unissued resolving pair to a module load job.
    /// The record contains only guest identities. It grants no loader access.
    pub fn import(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        request: Import,
    ) -> Result<(), Fault<H::Error>> {
        if *promise != Promise::new(request.promise).0 {
            return Err(Fault::InvalidState);
        }
        self.insert(host, budget, Queued::primary(Job::Import(request)), None)?;
        promise.state = State::pending(Phase::Queued(Owner::Import), false);
        Ok(())
    }

    /// After consuming the load, append its result behind the jobs scheduled
    /// by module evaluation. Reactions attached in the meantime stay dormant.
    pub fn imported(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        result: Result<ObjectId, Value>,
    ) -> Result<(), Fault<H::Error>> {
        let job = Job::Imported {
            promise: promise.pair.promise,
            result,
        };
        let phase = promise
            .phase(Phase::Queued(Owner::Import))
            .ok_or(Fault::InvalidState)?;
        self.insert(host, budget, Queued::primary(job), None)?;
        *phase = Phase::Queued(Owner::Imported);
        Ok(())
    }

    /// `ContinueDynamicImport` uses an internal reaction even if the
    /// evaluation promise has settled. Only its result can release the pair.
    pub fn await_import(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        evaluation: &mut Promise,
        namespace: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let reaction =
            ImportReaction::new(promise, evaluation, namespace).ok_or(Fault::InvalidState)?;
        let phase = promise
            .phase(Phase::Queued(Owner::Import))
            .ok_or(Fault::InvalidState)?;
        self.attach(
            host,
            budget,
            evaluation,
            Queued::primary(Job::ImportReaction(reaction)),
        )?;
        *phase = Phase::Queued(Owner::ImportReaction);
        Ok(())
    }

    /// Inspect a job while preparing any required host storage.
    pub fn peek(&self) -> Result<Option<Queued>, Fault<H::Error>> {
        self.ready_jobs().next(self)
    }

    /// Remove one job before invoking guest code. A callback may enqueue more
    /// jobs, which run after the remainder of the FIFO.
    pub fn pop(&mut self, host: &H, budget: &mut Budget) -> Result<Option<Job>, Fault<H::Error>> {
        budget.check(host)?;
        if self.ready.count == 0 {
            return Ok(None);
        }
        let (job, rest) = self.take(host, budget, self.ready, Payload::job)?;
        self.ready = rest;
        Ok(Some(job.job))
    }

    /// Charge a queued generator request until its capability is taken for
    /// settlement. Only ready Promise jobs count towards `ready()`.
    pub fn push_request(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests,
        request: Request,
    ) -> Result<(), Fault<H::Error>> {
        let mut quota = budget.reserve(host, Resource::Jobs, 1)?;
        self.link(
            host,
            &mut quota,
            Payload::Request(owner, request),
            Some(&mut requests.0),
        )?;
        quota.keep();
        Ok(())
    }

    pub fn first_request(
        &self,
        owner: ObjectId,
        mut requests: Requests,
    ) -> Result<Option<Request>, Fault<H::Error>> {
        requests.0.next(self, |v| v.request(owner))
    }

    pub fn pop_request(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests,
    ) -> Result<Request, Fault<H::Error>> {
        let (request, rest) = self.take(host, budget, requests.0, |v| v.request(owner))?;
        requests.0 = rest;
        Ok(request)
    }

    fn slot(&self, id: u32) -> Result<&JobSlot, Fault<H::Error>> {
        let slots = self.slots.read()?;
        if slots.is_empty() {
            return Err(Fault::InvalidState);
        }
        slots.get(index(id)?).ok_or(Fault::Capacity)
    }

    fn take<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        list: List,
        decode: impl FnOnce(Payload) -> Option<T>,
    ) -> Result<(T, List), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let head = list.first;
        let slots = self.slots.write()?;
        if slots.is_empty() {
            return Err(Fault::InvalidState);
        }
        let slot = slots.get_mut(index(head)?).ok_or(Fault::Capacity)?;
        let item = slot.payload.and_then(decode).ok_or(Fault::InvalidState)?;
        let rest = list.rest(slot.next).ok_or(Fault::InvalidState)?;
        budget.check(host)?;
        budget.release(Resource::Jobs, 1)?;
        *slot = JobSlot {
            payload: None,
            next: self.free,
        };
        self.free = Some(head);
        Ok((item, rest))
    }

    /// Rebuild private links only from logical records. Retain both
    /// reservations until all heap references and counts have been checked.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        timers: usize,
        decode: impl FnOnce(
            &mut Decoder<'_, H, R>,
            u32,
            &mut Restore<'_, H>,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("jobs")?;
        let capacity = input.named_size("capacity")?;
        let ready = input.named_u32("ready_count")?;
        let count = index(ready)?;
        let total = input.expected(Resource::Jobs);
        // Timed waits already validated in the heap consume the same quota
        // as ready jobs and generator requests, but have no arena records.
        let queued = total.checked_sub(timers).ok_or(SnapshotError::Invalid)?;
        let requests = queued.checked_sub(count).ok_or(SnapshotError::Invalid)?;
        if u32::try_from(capacity).is_err() || queued > capacity {
            return Err(SnapshotError::Invalid);
        }
        // An import rejected with undefined needs a tag, owner, flag and value tag.
        // Each request has a completion tag, value and two callbacks.
        let minimum = count
            .checked_mul(7)
            .and_then(|bytes| bytes.checked_add(requests.checked_mul(10)?))
            .ok_or(SnapshotError::Invalid)?;
        input.require_remaining(minimum)?;
        if input.legacy_jobs() {
            input.reprice_store::<LegacyJobSlot, JobSlot>(budget, capacity)?;
        } else {
            input.require_store::<JobSlot>(budget, capacity)?;
        }
        input.check()?;
        let mut quota = budget.reserve(host, Resource::Jobs, total)?;
        let mut memory = quota.reserve(host, Resource::MemoryBytes, 0)?;
        let mut jobs = Self::new();
        if capacity != 0 {
            let buffer =
                pin!(memory.extend_storage(host, capacity, || host.job_buffer(capacity))).await?;
            jobs.slots = Storage::accepted(buffer, capacity);
            jobs.free = initialize_free(host, &mut memory, jobs.slots.write()?, 0)?;
        }
        let mut staged = Restore {
            host,
            budget: &mut memory,
            jobs: &mut jobs,
            requests,
        };
        decode(input, ready, &mut staged)?;
        input.end()?;
        if staged.requests != 0 || jobs.ready() != ready {
            return Err(SnapshotError::Invalid);
        }
        memory.check(host)?;
        memory.keep();
        quota.keep();
        Ok(jobs)
    }

    fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        job: Queued,
        dormant: Option<&mut List>,
    ) -> Result<(), Fault<H::Error>> {
        let mut quota = budget.reserve(host, Resource::Jobs, usize::from(dormant.is_none()))?;
        self.link(host, &mut quota, Payload::Job(job), dormant)?;
        quota.keep();
        Ok(())
    }

    fn link(
        &mut self,
        host: &H,
        budget: &mut Budget,
        payload: Payload,
        dormant: Option<&mut List>,
    ) -> Result<(), Fault<H::Error>> {
        let head = self.free.ok_or(Fault::Capacity)?;
        let slots = self.slots.write()?;
        let pos = index(head)?;
        let free = slots.get(pos).ok_or(Fault::Capacity)?;
        if free.payload.is_some() {
            return Err(Fault::InvalidState);
        }
        let next = free.next;
        budget.check(host)?;
        let list = match dormant {
            Some(list) => list,
            None if matches!(
                payload,
                Payload::Job(Queued {
                    job: Job::Import(_),
                    ..
                })
            ) =>
            {
                &mut self.ready
            }
            None => self.pending.as_mut().unwrap_or(&mut self.ready),
        };
        if let Payload::Request(owner, _) = payload
            && list.count != 0
        {
            let last = slots.get(index(list.last)?).ok_or(Fault::Capacity)?;
            if last.payload.and_then(|v| v.request(owner)).is_none() {
                return Err(Fault::InvalidState);
            }
        }
        list.append(
            slots,
            List {
                first: head,
                last: head,
                count: 1,
            },
        )?;
        *slots.get_mut(pos).ok_or(Fault::Capacity)? = JobSlot {
            payload: Some(payload),
            next: None,
        };
        self.free = next;
        Ok(())
    }
}

impl<H: JobHost> Default for Jobs<H> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Capturing<'a, H: JobHost>(&'a mut Jobs<H>);

impl<H: JobHost> Capturing<'_, H> {
    pub const fn jobs(&mut self) -> &mut Jobs<H> {
        self.0
    }
}

impl<H: JobHost> Drop for Capturing<'_, H> {
    fn drop(&mut self) {
        self.0.pending = None;
    }
}

/// Holds exclusive access to the staged reactions until the heap and
/// queue can commit together. No callback or suspension may intervene.
pub struct SettlementPlan<'a, H: JobHost> {
    jobs: &'a mut Jobs<H>,
    promise: Promise,
    result: Settlement,
}

impl<H: JobHost> SettlementPlan<'_, H> {
    pub fn commit(mut self, host: &H, budget: &mut Budget) -> Result<Promise, Fault<H::Error>> {
        let State::Pending { reactions, .. } = self.promise.state else {
            return Err(Fault::InvalidState);
        };
        let count = usize::try_from(reactions.count).map_err(|_| Fault::Overflow)?;
        let mut quota = budget.reserve(host, Resource::Jobs, count)?;
        if count != 0 {
            let slots = self.jobs.slots.write()?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            quota.check(host)?;
            self.jobs
                .pending
                .as_mut()
                .unwrap_or(&mut self.jobs.ready)
                .append(slots, reactions)?;
        }
        self.promise.state = State::Settled {
            result: self.result,
            handled: self.promise.handled(),
        };
        quota.keep();
        Ok(self.promise)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Promise {
    pair: Resolver,
    state: State,
}

impl Promise {
    pub const fn new(id: ObjectId) -> (Self, Resolver) {
        let pair = Resolver {
            promise: id,
            round: 0,
        };
        let state = State::pending(Phase::Open, false);
        (Self { pair, state }, pair)
    }

    /// No resolving functions exist while the disposer looks up and
    /// invokes return. The result is not yet visible to guest code.
    pub const fn unpublished_disposal(id: ObjectId) -> Self {
        let (_, pair) = Self::new(id);
        Self {
            pair,
            state: State::pending(Phase::PreparingDisposal, false),
        }
    }

    /// Record an atomic wait on a fresh intrinsic promise. Both
    /// stores publish in order, with the buffer first and the resolver last.
    pub const fn waiting(id: ObjectId, waiter: Waiter) -> Option<Self> {
        let Some(state) = State::waiting(id, waiter, false) else {
            return None;
        };
        let (_, pair) = Self::new(id);
        Some(Self { pair, state })
    }

    pub const fn waiter(self) -> Option<Waiter> {
        if let State::Waiting { waiter, .. } = self.state {
            Some(waiter)
        } else {
            None
        }
    }

    /// Enable just the resolving pair that immediately follows removal of
    /// this atomic waiter. Even a restored alias cannot resolve it earlier.
    pub fn wake<E>(&mut self, budget: &mut Budget, pair: Resolver) -> Result<(), Fault<E>> {
        let State::Waiting {
            waiter,
            reactions,
            handled,
        } = self.state
        else {
            return Err(Fault::InvalidState);
        };
        if self.pair != pair {
            return Err(Fault::InvalidState);
        }
        if waiter.deadline.is_some() {
            budget.release(Resource::Jobs, 1)?;
        }
        self.state = State::Pending {
            phase: Phase::Open,
            reactions,
            handled,
        };
        Ok(())
    }

    /// A fresh, settled intrinsic promise with no reactions. Only undefined
    /// can fulfill it here, so a thenable can never bypass assimilation.
    pub const fn completed(id: ObjectId, result: Result<(), Value>) -> Self {
        let (mut promise, _) = Self::new(id);
        let result = match result {
            Ok(()) => Settlement::Fulfilled(Value::Undefined),
            Err(reason) => Settlement::Rejected(reason),
        };
        promise.state = State::Settled {
            result,
            handled: false,
        };
        promise
    }

    /// Consume a resolving pair before any observable Get(then). The VM
    /// writes the slot back and reloads it after the getter, which may have
    /// attached additional reactions. Duplicate calls are ignored.
    pub fn claim(&mut self, pair: Resolver) -> bool {
        let State::Pending { phase, .. } = &mut self.state else {
            return false;
        };
        if *phase != Phase::Open || self.pair != pair {
            return false;
        }
        *phase = Phase::Claimed;
        true
    }

    /// The new pair cannot be used until the thenable job issues its
    /// resolving functions. No stale pair can reactivate a promise.
    pub fn start_thenable(&mut self, pair: Resolver) -> bool {
        self.pair == pair && self.release(Owner::Thenable).is_some()
    }

    /// Issue the first resolving pair only to the import's completion job.
    pub fn start_imported(&mut self) -> Option<Resolver> {
        self.release(Owner::Imported)
    }

    /// An iterator disposer never publishes resolving functions. Its fresh
    /// result belongs solely to the reaction awaiting the return value.
    pub fn await_disposal(&mut self, source: ObjectId, output: ObjectId) -> Option<Reactions> {
        if source == output || *self != Self::unpublished_disposal(output) {
            return None;
        }
        *self.phase(Phase::PreparingDisposal)? = Phase::Queued(Owner::Disposal(source));
        Some(Reactions::Dispose(Disposal { output }))
    }

    /// Restore exactly one reaction from the source recorded on its output.
    pub fn link_disposal(&mut self, source: ObjectId) -> Option<Reactions> {
        let owner = Owner::Disposal(source);
        *self.phase(Phase::Unlinked(owner))? = Phase::Queued(owner);
        Some(Reactions::Dispose(Disposal {
            output: self.pair.promise,
        }))
    }

    fn release(&mut self, owner: Owner) -> Option<Resolver> {
        *self.phase(Phase::Queued(owner))? = Phase::Open;
        Some(self.pair)
    }

    fn phase(&mut self, expected: Phase) -> Option<&mut Phase> {
        let State::Pending { phase, .. } = &mut self.state else {
            return None;
        };
        if *phase != expected {
            return None;
        }
        Some(phase)
    }

    pub const fn result(self) -> Option<Settlement> {
        match self.state {
            State::Pending { .. } | State::Waiting { .. } => None,
            State::Settled { result, .. } => Some(result),
        }
    }

    pub const fn dormant(self) -> Records {
        match self.state {
            State::Pending { reactions, .. } | State::Waiting { reactions, .. } => {
                Records(reactions)
            }
            State::Settled { .. } => Records(List::EMPTY),
        }
    }

    /// Internal module evaluation consumes the result of a dependency.
    /// It has no guest handler and schedules no extra promise reaction.
    pub const fn observe(&mut self) -> bool {
        let State::Settled { handled, .. } = &mut self.state else {
            return false;
        };
        *handled = true;
        true
    }

    pub const fn handled(self) -> bool {
        match self.state {
            State::Pending { handled, .. }
            | State::Waiting { handled, .. }
            | State::Settled { handled, .. } => handled,
        }
    }

    /// Mark an original, unused resolver pair as the exclusive output
    /// of one suspended operation. Job restore reopens it after all
    /// possible owners have been checked, before linking dormant jobs.
    pub fn reserve_result(&mut self, pair: Resolver) -> bool {
        let State::Pending {
            phase, reactions, ..
        } = &mut self.state
        else {
            return false;
        };
        if *phase != Phase::Open || self.pair != pair || pair.round != 0 || reactions.count != 0 {
            return false;
        }
        *phase = Phase::Reserved;
        true
    }

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        self.pair.promise = gc.object(self.pair.promise)?;
        match &mut self.state {
            State::Waiting {
                waiter, reactions, ..
            } => {
                waiter.buffer = gc.object(waiter.buffer)?;
                waiter.resolve = gc.object(waiter.resolve)?;
                reactions.gc(gc)
            }
            State::Pending {
                reactions, phase, ..
            } => {
                if let Phase::Queued(Owner::Disposal(source)) = phase {
                    *source = gc.object(*source)?;
                }
                reactions.gc(gc)
            }
            State::Settled { result, .. } => result.gc(gc),
        }
    }

    /// The job stream separately encodes the reactions in registration
    /// order. No list indices or spare slot contents enter the snapshot.
    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.begin("promise")?;
        self.pair.write_snapshot(out)?;
        out.named_flag("handled", self.handled())?;
        match self.state {
            State::Pending {
                phase: Phase::Open, ..
            } => out.named_u8("state", 0),
            State::Pending {
                phase: Phase::Queued(owner),
                ..
            } => {
                out.named_u8(
                    "state",
                    match owner {
                        Owner::Disposal(_) => DISPOSING,
                        Owner::Thenable => 1,
                        Owner::Import => 4,
                        Owner::Imported => 7,
                        Owner::ImportReaction => 8,
                    },
                )?;
                if let Owner::Disposal(source) = owner {
                    out.named_u32("disposal_source", source.index())?;
                }
                Ok(())
            }
            State::Waiting { waiter, .. } => {
                if let Some(deadline) = waiter.deadline {
                    out.named_u8("state", 6)?;
                    out.named_u64("deadline_ms", deadline.as_millis().cast_unsigned())?;
                } else {
                    out.named_u8("state", 5)?;
                }
                out.named_u32("buffer_id", waiter.buffer.index())?;
                out.named_size("byte_offset", waiter.byte_offset)?;
                out.named_u32("resolve_id", waiter.resolve.index())
            }
            State::Pending {
                phase: Phase::Claimed | Phase::PreparingDisposal,
                ..
            } => Err(SnapshotError::Busy),
            State::Pending {
                phase: Phase::Unlinked(_) | Phase::Reserved,
                ..
            } => Err(SnapshotError::Invalid),
            State::Settled {
                result: Settlement::Fulfilled(value),
                ..
            } => {
                out.named_u8("state", 2)?;
                out.named_value("result", value)
            }
            State::Settled {
                result: Settlement::Rejected(value),
                ..
            } => {
                out.named_u8("state", 3)?;
                out.named_value("result", value)
            }
        }?;
        out.end()
    }

    /// Produces provisional slots. Job restore checks the owner, links
    /// every dormant list and validates all referenced guest values.
    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("promise")?;
        let pair = Resolver::read_snapshot(input)?;
        let handled = input.named_flag("handled")?;
        let tag = input.named_u8("state")?;
        let state = match tag {
            0 => State::pending(Phase::Open, handled),
            1 if pair.round != 0 => State::pending(Phase::Unlinked(Owner::Thenable), handled),
            4 if pair.round == 0 => State::pending(Phase::Unlinked(Owner::Import), handled),
            7 if pair.round == 0 => State::pending(Phase::Unlinked(Owner::Imported), handled),
            8 if pair.round == 0 => State::pending(Phase::Unlinked(Owner::ImportReaction), handled),
            DISPOSING if pair.round == 0 && !input.legacy_disposal() => {
                let source = ObjectId::new(input.named_u32("disposal_source")?);
                if source == pair.promise {
                    return Err(SnapshotError::Invalid);
                }
                State::pending(Phase::Unlinked(Owner::Disposal(source)), handled)
            }
            2 => {
                let value = input.named_value("result")?;
                if value == Value::Object(pair.promise) {
                    return Err(SnapshotError::Invalid);
                }
                State::Settled {
                    result: Settlement::Fulfilled(value),
                    handled,
                }
            }
            3 => State::Settled {
                result: Settlement::Rejected(input.named_value("result")?),
                handled,
            },
            tag @ (5 | 6) if pair.round == 0 => {
                let deadline = if tag == 6 {
                    let millis = input.named_u64("deadline_ms")?.cast_signed();
                    Some(Deadline::from_millis(millis).ok_or(SnapshotError::Invalid)?)
                } else {
                    None
                };
                let waiter = Waiter {
                    deadline,
                    buffer: ObjectId::new(input.named_u32("buffer_id")?),
                    byte_offset: input.named_size("byte_offset")?,
                    resolve: ObjectId::new(input.named_u32("resolve_id")?),
                };
                State::waiting(pair.promise, waiter, handled).ok_or(SnapshotError::Invalid)?
            }
            _ => return Err(SnapshotError::Invalid),
        };
        input.end()?;
        Ok(Self { pair, state })
    }

    /// Every queued pair must have been linked and no getter may
    /// still be active at a checkpoint.
    pub fn valid_idle(self, id: ObjectId, spent_fuel: usize) -> bool {
        // Retired resolver pairs need not remain on the heap. Each completed
        // round popped one job, and one queued round can still await its pop.
        if self.pair.round.saturating_sub(1) > u32::try_from(spent_fuel).unwrap_or(u32::MAX) {
            return false;
        }
        self.pair.promise == id
            && match self.state {
                State::Settled { .. } => true,
                State::Pending {
                    phase: Phase::Open | Phase::Queued(_),
                    reactions,
                    handled,
                }
                | State::Waiting {
                    reactions, handled, ..
                } => handled == (reactions.count != 0),
                State::Pending { .. } => false,
            }
    }

    /// The owning reaction can appear later in the stream on another
    /// promise's dormant list. Such owners need a final idle check.
    pub const fn unlinked_reaction(&self) -> bool {
        matches!(
            self.state,
            State::Pending {
                phase: Phase::Unlinked(Owner::ImportReaction | Owner::Disposal(_)),
                ..
            }
        )
    }

    fn claimed(self, pair: Resolver) -> Option<List> {
        if self.pair != pair {
            return None;
        }
        match self.state {
            State::Pending {
                reactions,
                phase: Phase::Claimed,
                ..
            } => Some(reactions),
            State::Pending { .. } | State::Waiting { .. } | State::Settled { .. } => None,
        }
    }
}

/// Only an explicit wake can open an atomic wait. Keeping its data
/// alongside the handled flag avoids enlarging every heap slot.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Pending {
        reactions: List,
        phase: Phase,
        handled: bool,
    },
    Waiting {
        reactions: List,
        waiter: Waiter,
        handled: bool,
    },
    Settled {
        result: Settlement,
        handled: bool,
    },
}

impl State {
    const fn waiting(id: ObjectId, waiter: Waiter, handled: bool) -> Option<Self> {
        if !waiter.byte_offset.is_multiple_of(4)
            || waiter.buffer.index() >= id.index()
            || waiter.resolve.index() <= id.index()
        {
            return None;
        }
        Some(Self::Waiting {
            reactions: List::EMPTY,
            waiter,
            handled,
        })
    }

    const fn reactions(&mut self) -> (Option<&mut List>, &mut bool) {
        match self {
            Self::Pending {
                reactions, handled, ..
            }
            | Self::Waiting {
                reactions, handled, ..
            } => (Some(reactions), handled),
            Self::Settled { handled, .. } => (None, handled),
        }
    }

    const fn pending(phase: Phase, handled: bool) -> Self {
        Self::Pending {
            reactions: List::EMPTY,
            phase,
            handled,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
    PreparingDisposal,
    Claimed,
    Queued(Owner),
    /// A provisional snapshot must supply exactly one matching job.
    Unlinked(Owner),
    /// An exclusive async result during snapshot validation.
    Reserved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Owner {
    Disposal(ObjectId),
    Thenable,
    Import,
    Imported,
    ImportReaction,
}

/// The key is the backing object and its absolute byte index. Different
/// integer views can wait on and notify the same location.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Waiter {
    pub buffer: ObjectId,
    pub byte_offset: usize,
    pub resolve: ObjectId,
    pub deadline: Option<Deadline>,
}

/// UTC milliseconds when a timeout can first fire. A deadline beyond
/// the clock's range is still a finite job that notification can cancel.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Deadline(NonZeroU64);

impl Deadline {
    pub const BEYOND_CLOCK: Self = Self(NonZeroU64::MAX);
    const SIGN_BIT: u64 = 1 << 63;

    pub fn from_millis(millis: i64) -> Option<Self> {
        if millis != i64::MAX {
            Time::from_millis(millis)?;
            // A queued delay is at least one millisecond beyond a valid start.
            Time::from_millis(millis.checked_sub(1)?)?;
        }
        // Bias by the least signed value to preserve chronological order.
        // The clock excludes i64::MIN, leaving zero for indefinite waits.
        Some(Self(NonZeroU64::new(
            millis.cast_unsigned() ^ Self::SIGN_BIT,
        )?))
    }

    pub const fn as_millis(self) -> i64 {
        (self.0.get() ^ Self::SIGN_BIT).cast_signed()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settlement {
    Fulfilled(Value),
    Rejected(Value),
}

impl Settlement {
    const fn select<T>(self, fulfilled: T, rejected: T) -> (T, Value)
    where
        T: Copy,
    {
        match self {
            Self::Fulfilled(value) => (fulfilled, value),
            Self::Rejected(reason) => (rejected, reason),
        }
    }

    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        let (Self::Fulfilled(value) | Self::Rejected(value)) = self;
        *value = gc.value(*value)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Function {
    Resolve(Resolver),
    Reject(Resolver),
    Executor {
        id: ObjectId,
        capture: Capture,
    },
    Finally {
        ctor: ObjectId,
        callback: ObjectId,
        rejected: bool,
    },
    Thunk(Settlement),
    Element(Element),
    RejectElement(ObjectId),
}

impl Function {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Resolve(pair) | Self::Reject(pair) => pair.promise = gc.object(pair.promise)?,
            Self::Executor { id, capture } => {
                *id = gc.object(*id)?;
                if let Capture::Ready(callbacks) = capture {
                    callbacks.gc(gc)?;
                }
            }
            Self::Finally { ctor, callback, .. } => {
                *ctor = gc.object(*ctor)?;
                *callback = gc.object(*callback)?;
            }
            Self::Thunk(result) => result.gc(gc)?,
            Self::Element(element) => element.gc(gc)?,
            Self::RejectElement(id) => *id = gc.object(*id)?,
        }
        Ok(())
    }

    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.begin("promise_function")?;
        match *self {
            Self::Resolve(pair) => {
                out.named_u8("kind", 0)?;
                pair.write_snapshot(out)
            }
            Self::Reject(pair) => {
                out.named_u8("kind", 1)?;
                pair.write_snapshot(out)
            }
            Self::Finally {
                ctor,
                callback,
                rejected,
            } => {
                out.named_u8("kind", 3)?;
                out.named_u32("constructor_id", ctor.index())?;
                out.named_u32("callback_id", callback.index())?;
                out.named_flag("rejected", rejected)
            }
            Self::Element(element) => {
                out.named_u8("kind", 6)?;
                element.write_snapshot(out)
            }
            Self::RejectElement(id) => {
                out.named_u8("kind", 7)?;
                out.named_u32("primary_id", id.index())
            }
            Self::Thunk(Settlement::Fulfilled(value)) => {
                out.named_u8("kind", 4)?;
                out.named_value("result", value)
            }
            Self::Thunk(Settlement::Rejected(value)) => {
                out.named_u8("kind", 5)?;
                out.named_value("result", value)
            }
            Self::Executor { id, capture } => {
                out.named_u8("kind", 2)?;
                out.named_u32("executor_id", id.index())?;
                match capture {
                    Capture::Empty => out.named_u8("capture", 0),
                    Capture::Invalid => out.named_u8("capture", 1),
                    Capture::Ready(callbacks) => {
                        out.named_u8("capture", 2)?;
                        out.named_u32("resolve_id", callbacks.resolve.index())?;
                        out.named_u32("reject_id", callbacks.reject.index())
                    }
                }
            }
        }?;
        out.end()
    }

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("promise_function")?;
        let function = match input.named_u8("kind")? {
            0 => Self::Resolve(Resolver::read_snapshot(input)?),
            1 => Self::Reject(Resolver::read_snapshot(input)?),
            2 => {
                let id = ObjectId::new(input.named_u32("executor_id")?);
                let capture = match input.named_u8("capture")? {
                    0 => Capture::Empty,
                    1 => Capture::Invalid,
                    2 => Capture::Ready(Callbacks {
                        resolve: ObjectId::new(input.named_u32("resolve_id")?),
                        reject: ObjectId::new(input.named_u32("reject_id")?),
                    }),
                    _ => return Err(SnapshotError::Invalid),
                };
                Self::Executor { id, capture }
            }
            3 => Self::Finally {
                ctor: ObjectId::new(input.named_u32("constructor_id")?),
                callback: ObjectId::new(input.named_u32("callback_id")?),
                rejected: input.named_flag("rejected")?,
            },
            4 => Self::Thunk(Settlement::Fulfilled(input.named_value("result")?)),
            5 => Self::Thunk(Settlement::Rejected(input.named_value("result")?)),
            6 => Self::Element(Element::read_snapshot(input)?),
            7 => Self::RejectElement(ObjectId::new(input.named_u32("primary_id")?)),
            _ => return Err(SnapshotError::Invalid),
        };
        input.end()?;
        Ok(function)
    }
}

/// State of a capability executor. Two undefined arguments leave it
/// empty. Other invalid arguments fail only after construction returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    Empty,
    Invalid,
    Ready(Callbacks),
}

/// Identity of the shared one-shot cell for a resolve/reject pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resolver {
    promise: ObjectId,
    round: u32,
}

impl Resolver {
    pub const fn promise(self) -> ObjectId {
        self.promise
    }

    /// Queued pairs have not issued their callbacks. Earlier rounds
    /// may survive in guest objects, but remain permanently consumed.
    pub fn issued(self, promise: Promise) -> bool {
        self.promise == promise.pair.promise
            && (self.round < promise.pair.round
                || (self.round == promise.pair.round
                    && !matches!(
                        promise.state,
                        State::Pending {
                            phase: Phase::PreparingDisposal | Phase::Queued(_) | Phase::Unlinked(_),
                            ..
                        }
                    )))
    }

    fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u32("promise_id", self.promise.index())?;
        out.named_u32("round", self.round)
    }

    fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self {
            promise: ObjectId::new(input.named_u32("promise_id")?),
            round: input.named_u32("round")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Import {
    pub promise: ObjectId,
    pub referrer: u32,
    pub name: ModuleName,
}

/// One import waiting for a module's shared evaluation. The resolving
/// pair is private until this reaction runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImportReaction {
    pub promise: ObjectId,
    pub evaluation: ObjectId,
    pub namespace: ObjectId,
}

impl ImportReaction {
    fn new(promise: &Promise, evaluation: &Promise, namespace: ObjectId) -> Option<Self> {
        let owner = promise.pair.promise;
        let source = evaluation.pair.promise;
        if owner == source
            || owner == namespace
            || source == namespace
            || evaluation.pair.round != 0
            || !matches!(
                evaluation.state,
                State::Pending {
                    phase: Phase::Open,
                    ..
                } | State::Settled {
                    result: Settlement::Fulfilled(Value::Undefined) | Settlement::Rejected(_),
                    ..
                }
            )
        {
            return None;
        }
        Some(Self {
            promise: owner,
            evaluation: source,
            namespace,
        })
    }

    /// Read the immutable evaluation outcome once, before issuing
    /// callbacks. A rejection keeps the original thrown value.
    pub fn start(
        self,
        promise: &mut Promise,
        evaluation: &Promise,
    ) -> Option<(Resolver, Result<ObjectId, Value>)> {
        if !evaluation.handled() || self != Self::new(promise, evaluation, self.namespace)? {
            return None;
        }
        let result = match evaluation.result()? {
            Settlement::Fulfilled(_) => Ok(self.namespace),
            Settlement::Rejected(reason) => Err(reason),
        };
        Some((promise.release(Owner::ImportReaction)?, result))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    /// The settlement is immutable by the time the job becomes ready.
    Reaction {
        promise: ObjectId,
        reactions: Reactions,
    },
    Thenable {
        resolver: Resolver,
        thenable: ObjectId,
        then: ObjectId,
    },
    Import(Import),
    Imported {
        promise: ObjectId,
        result: Result<ObjectId, Value>,
    },
    ImportReaction(ImportReaction),
}

impl Job {
    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Reaction { promise, reactions } => {
                *promise = gc.object(*promise)?;
                reactions.gc(gc)?;
            }
            Self::Thenable {
                resolver,
                thenable,
                then,
            } => {
                resolver.promise = gc.object(resolver.promise)?;
                *thenable = gc.object(*thenable)?;
                *then = gc.object(*then)?;
            }
            Self::Import(request) => {
                request.promise = gc.object(request.promise)?;
                request.referrer = gc.index(Space::Program, request.referrer)?;
                request.name.specifier = gc.string(request.name.specifier)?;
                if let Some(id) = &mut request.name.module_type {
                    *id = gc.string(*id)?;
                }
            }
            Self::Imported { promise, result } => {
                *promise = gc.object(*promise)?;
                match result {
                    Ok(id) => *id = gc.object(*id)?,
                    Err(v) => *v = gc.value(*v)?,
                }
            }
            Self::ImportReaction(reaction) => {
                reaction.promise = gc.object(reaction.promise)?;
                reaction.evaluation = gc.object(reaction.evaluation)?;
                reaction.namespace = gc.object(reaction.namespace)?;
            }
        }
        Ok(())
    }
}

/// `HostEnqueuePromiseJob` fixes two independent identities. A null source
/// ends the search for a referrer, including at a nested checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JobContext {
    pub realm: RealmId,
    pub source: Option<ScriptOrModule>,
}

/// A job's realm survives revocation of any proxy in its callback chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Queued {
    pub job: Job,
    pub context: JobContext,
}

impl Queued {
    fn stage<E>(&mut self, realm: RealmId) -> Result<(), Fault<E>> {
        if matches!(self.job, Job::ImportReaction(_)) && realm != RealmId::PRIMARY {
            return Err(Fault::InvalidState);
        }
        self.context.realm = realm;
        Ok(())
    }

    /// Module loads and their completions belong to the primary realm.
    const fn primary(job: Job) -> Self {
        Self {
            job,
            context: JobContext {
                realm: RealmId::PRIMARY,
                source: None,
            },
        }
    }
}

#[derive(Clone, Copy)]
pub struct Callback {
    pub function: ObjectId,
    pub realm: RealmId,
}

/// Only attaching or restoring a matching iterator result creates this
/// reaction. Its handle alone cannot authorize settlement on another heap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Disposal {
    output: ObjectId,
}

impl Disposal {
    pub const fn output(self) -> ObjectId {
        self.output
    }

    /// Consume ownership without ever issuing resolving functions. A
    /// successful return always maps to undefined, never to a thenable.
    pub fn start(self, result: &mut Promise, source: &Promise) -> Option<(Resolver, Settlement)> {
        if result.pair.promise != self.output || !source.handled() {
            return None;
        }
        let outcome = match source.result()? {
            Settlement::Fulfilled(_) => Settlement::Fulfilled(Value::Undefined),
            Settlement::Rejected(reason) => Settlement::Rejected(reason),
        };
        let owner = Owner::Disposal(source.pair.promise);
        *result.phase(Phase::Queued(owner))? = Phase::Claimed;
        Some((result.pair, outcome))
    }
}

/// A missing handler must be able to forward the settlement to the
/// result capability. Await has no such capability and supplies both handlers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reactions {
    /// A private iterator result, not a guest-provided handler or capability.
    Dispose(Disposal),
    Then {
        fulfilled: Option<ObjectId>,
        rejected: Option<ObjectId>,
        capability: Callbacks,
    },
    Await {
        fulfilled: ObjectId,
        rejected: ObjectId,
    },
}

impl Reactions {
    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        match self {
            Self::Dispose(disposal) => {
                disposal.output = gc.object(disposal.output)?;
            }
            Self::Then {
                fulfilled,
                rejected,
                capability,
            } => {
                for id in [fulfilled, rejected].into_iter().flatten() {
                    *id = gc.object(*id)?;
                }
                capability.gc(gc)?;
            }
            Self::Await {
                fulfilled,
                rejected,
            } => {
                *fulfilled = gc.object(*fulfilled)?;
                *rejected = gc.object(*rejected)?;
            }
        }
        Ok(())
    }

    /// Enqueue, restore and dispatch must agree on the function to call.
    pub const fn selected(self, result: Settlement) -> Reaction {
        match self {
            Self::Dispose(disposal) => Reaction::Dispose(disposal),
            Self::Then {
                fulfilled,
                rejected,
                capability,
            } => {
                let (handler, argument) = result.select(fulfilled, rejected);
                if let Some(function) = handler {
                    Reaction::Handler {
                        function,
                        argument,
                        capability: Some(capability),
                    }
                } else {
                    let (function, argument) = capability.selected(result);
                    Reaction::Forward { function, argument }
                }
            }
            Self::Await {
                fulfilled,
                rejected,
            } => {
                let (function, argument) = result.select(fulfilled, rejected);
                Reaction::Handler {
                    function,
                    argument,
                    capability: None,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reaction {
    Dispose(Disposal),
    Handler {
        function: ObjectId,
        argument: Value,
        capability: Option<Callbacks>,
    },
    Forward {
        function: ObjectId,
        argument: Value,
    },
}

impl Reaction {
    /// Forwarding uses the callback's own realm, not the source promise's
    /// or the target behind a proxy, for observable trap arguments and errors.
    pub const fn realm_target(self, source: ObjectId) -> RealmTarget {
        match self {
            Self::Handler { function, .. } => RealmTarget::Handler { source, function },
            Self::Forward { function, .. } => RealmTarget::Direct(function),
            Self::Dispose(disposal) => RealmTarget::Direct(disposal.output()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Callbacks {
    pub resolve: ObjectId,
    pub reject: ObjectId,
}

impl Callbacks {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        self.resolve = gc.object(self.resolve)?;
        self.reject = gc.object(self.reject)?;
        Ok(())
    }

    pub const fn selected(self, result: Settlement) -> (ObjectId, Value) {
        result.select(self.resolve, self.reject)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealmTarget {
    /// Walk the handler's function chain, checking the source for internal awaits.
    Handler {
        source: ObjectId,
        function: ObjectId,
    },
    /// Use the object's own realm without following bound or proxy targets.
    Direct(ObjectId),
}

/// Only ready jobs have an observable enqueue-time realm.
pub struct Ready(Records);

impl Ready {
    pub const fn count(&self) -> u32 {
        self.0.count()
    }

    pub fn next<H>(&mut self, jobs: &Jobs<H>) -> Result<Option<Queued>, Fault<H::Error>>
    where
        H: JobHost,
    {
        self.0.entry(jobs)
    }
}

/// Traverse a list in order while its queue and heap remain stationary.
pub struct Records(List);

impl Records {
    pub const fn count(&self) -> u32 {
        self.0.count
    }

    pub fn next<H>(&mut self, jobs: &Jobs<H>) -> Result<Option<Job>, Fault<H::Error>>
    where
        H: JobHost,
    {
        Ok(self.entry(jobs)?.map(|entry| entry.job))
    }

    fn entry<H>(&mut self, jobs: &Jobs<H>) -> Result<Option<Queued>, Fault<H::Error>>
    where
        H: JobHost,
    {
        self.0.next(jobs, Payload::job)
    }
}

/// Provisional queue with capacity and queued-job reservations already held.
/// Only a successful, complete restore can turn this into a running queue.
pub struct Restore<'a, H: JobHost> {
    host: &'a H,
    budget: &'a mut Budget,
    jobs: &'a mut Jobs<H>,
    requests: usize,
}

impl<H: JobHost> Restore<'_, H> {
    /// Called at the result's slot, after all earlier request owners.
    pub fn open_result(&self, result: &mut Promise) -> bool {
        if let State::Pending { phase, .. } = &mut result.state
            && *phase == Phase::Reserved
        {
            *phase = Phase::Open;
            return true;
        }
        false
    }

    /// Reconstruct one nonempty FIFO. Never accept private arena links
    /// or admit requests beyond the original checkpoint's live charge.
    pub fn read_requests<R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        mut validate: impl FnMut(Value, Callbacks) -> Result<(), Fault<H::Error>>,
    ) -> Result<Requests, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("queue")?;
        let count = index(input.named_u32("request_count")?)?;
        if count == 0 || count > self.requests {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(count.checked_mul(10).ok_or(SnapshotError::Invalid)?)?;
        let mut queue = Requests::EMPTY;
        for _ in 0..count {
            if self.jobs.free.is_none() {
                return Err(SnapshotError::Invalid);
            }
            input.begin("request")?;
            let tag = input.named_u8("completion")?;
            let value = input.named_value("value")?;
            let completion = match tag {
                0 => Resumption::Next(value),
                1 => Resumption::Return(value),
                2 => Resumption::Throw(value),
                _ => return Err(SnapshotError::Invalid),
            };
            let callbacks = Callbacks {
                resolve: ObjectId::new(input.named_u32("resolve_id")?),
                reject: ObjectId::new(input.named_u32("reject_id")?),
            };
            input.end()?;
            validate(value, callbacks).map_err(SnapshotError::link)?;
            self.jobs.link(
                self.host,
                self.budget,
                Payload::Request(
                    owner,
                    Request {
                        completion,
                        callbacks,
                    },
                ),
                Some(&mut queue.0),
            )?;
        }
        input.end()?;
        self.requests = self
            .requests
            .checked_sub(count)
            .ok_or(SnapshotError::Invalid)?;
        Ok(queue)
    }

    pub fn reaction<C>(
        &mut self,
        source: &mut Promise,
        reactions: Reactions,
        context: Option<JobContext>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Reaction {
            promise: source.pair.promise,
            reactions,
        };
        self.attach(source, job, context)
    }

    pub fn import_reaction<C>(
        &mut self,
        promise: &mut Promise,
        evaluation: &mut Promise,
        namespace: ObjectId,
        context: Option<JobContext>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let reaction =
            ImportReaction::new(promise, evaluation, namespace).ok_or(SnapshotError::Invalid)?;
        let phase = promise
            .phase(Phase::Unlinked(Owner::ImportReaction))
            .ok_or(SnapshotError::Invalid)?;
        self.attach(evaluation, Job::ImportReaction(reaction), context)?;
        *phase = Phase::Queued(Owner::ImportReaction);
        Ok(())
    }

    fn attach<C>(
        &mut self,
        source: &mut Promise,
        job: Job,
        context: Option<JobContext>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        if !source.handled()
            || self.jobs.free.is_none()
            || source.result().is_some() != context.is_some()
        {
            return Err(SnapshotError::Invalid);
        }
        let (list, _) = source.state.reactions();
        self.jobs.link(
            self.host,
            self.budget,
            Payload::Job(Queued {
                job,
                context: context.unwrap_or(JobContext {
                    realm: RealmId::PRIMARY,
                    source: None,
                }),
            }),
            list,
        )?;
        Ok(())
    }

    pub fn thenable<C>(
        &mut self,
        source: &mut Promise,
        thenable: ObjectId,
        then: Callback,
        origin: Option<ScriptOrModule>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        if source.pair.promise == thenable {
            return Err(SnapshotError::Invalid);
        }
        let job = Job::Thenable {
            resolver: source.pair,
            thenable,
            then: then.function,
        };
        self.queued(
            source,
            Owner::Thenable,
            Queued {
                job,
                context: JobContext {
                    realm: then.realm,
                    source: origin,
                },
            },
        )
    }

    pub fn import<C>(
        &mut self,
        source: &mut Promise,
        referrer: u32,
        name: ModuleName,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Import(Import {
            promise: source.pair.promise,
            referrer,
            name,
        });
        self.queued(source, Owner::Import, Queued::primary(job))
    }

    pub fn imported<C>(
        &mut self,
        source: &mut Promise,
        result: Result<ObjectId, Value>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Imported {
            promise: source.pair.promise,
            result,
        };
        self.queued(source, Owner::Imported, Queued::primary(job))
    }

    fn queued<C>(
        &mut self,
        source: &mut Promise,
        owner: Owner,
        job: Queued,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let phase = source
            .phase(Phase::Unlinked(owner))
            .ok_or(SnapshotError::Invalid)?;
        if self.jobs.free.is_none() {
            return Err(SnapshotError::Invalid);
        }
        self.jobs
            .link(self.host, self.budget, Payload::Job(job), None)?;
        *phase = Phase::Queued(owner);
        Ok(())
    }
}

/// The generator's pending requests. Only an executing or draining
/// generator has a queue. Its links are private to the job arena.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Requests(List);

impl Requests {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        self.0.gc(gc)
    }

    pub const EMPTY: Self = Self(List::EMPTY);

    pub const fn count(self) -> u32 {
        self.0.count
    }

    pub fn write_snapshot<H, W>(
        mut self,
        out: &mut Encoder<'_, H, W>,
        jobs: &Jobs<H>,
        owner: ObjectId,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: JobHost,
        W: Writer,
    {
        if self.count() == 0 {
            return Err(SnapshotError::Invalid);
        }
        out.begin("queue")?;
        out.named_u32("request_count", self.count())?;
        while let Some(request) = self.0.next(jobs, |v| v.request(owner))? {
            let (tag, value) = match request.completion {
                Resumption::Next(value) => (0, value),
                Resumption::Return(value) => (1, value),
                Resumption::Throw(value) => (2, value),
            };
            out.begin("request")?;
            out.named_u8("completion", tag)?;
            out.named_value("value", value)?;
            out.named_u32("resolve_id", request.callbacks.resolve.index())?;
            out.named_u32("reject_id", request.callbacks.reject.index())?;
            out.end()?;
        }
        out.end()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    pub completion: Resumption,
    pub callbacks: Callbacks,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resumption {
    Next(Value),
    Return(Value),
    Throw(Value),
}

/// Opaque storage for a reaction, ready job, generator request or free link.
#[derive(Clone, Copy, Default)]
pub struct JobSlot {
    payload: Option<Payload>,
    next: Option<u32>,
}

impl JobSlot {
    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if let Some(next) = &mut self.next {
            *next = gc.index(Space::Job, *next)?;
        }
        match self.payload.as_mut().ok_or(Fault::InvalidState)? {
            Payload::Request(owner, request) => {
                *owner = gc.object(*owner)?;
                request.callbacks.gc(gc)?;
                let (Resumption::Next(v) | Resumption::Throw(v) | Resumption::Return(v)) =
                    &mut request.completion;
                *v = gc.value(*v)?;
            }
            Payload::Job(queued) => {
                let context = &mut queued.context;
                context.realm = RealmId::new(gc.index(Space::Heap, context.realm.index())?);
                if let Some(source) = &mut context.source {
                    source.gc(gc)?;
                }
                queued.job.gc(gc)?;
            }
        }
        Ok(())
    }
}

// Through v32 a queued job retained only its realm, not the script or
// module that scheduled it. The checkpoint charged for every slot.
type LegacyJobSlot = (Option<Payload<(Job, RealmId)>>, Option<u32>);

#[derive(Clone, Copy)]
enum Payload<Q = Queued> {
    Job(Q),
    Request(ObjectId, Request),
}

impl Payload {
    const fn job(self) -> Option<Queued> {
        if let Self::Job(job) = self {
            Some(job)
        } else {
            None
        }
    }

    fn request(self, owner: ObjectId) -> Option<Request> {
        if let Self::Request(generator, request) = self
            && generator == owner
        {
            Some(request)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct List {
    first: u32,
    last: u32,
    count: u32,
}

impl List {
    const EMPTY: Self = Self {
        first: 0,
        last: 0,
        count: 0,
    };

    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if self.count != 0 {
            self.first = gc.index(Space::Job, self.first)?;
            self.last = gc.index(Space::Job, self.last)?;
        }
        Ok(())
    }

    fn next<H, T>(
        &mut self,
        jobs: &Jobs<H>,
        decode: impl FnOnce(Payload) -> Option<T>,
    ) -> Result<Option<T>, Fault<H::Error>>
    where
        H: JobHost,
    {
        if self.count == 0 {
            return Ok(None);
        }
        let slot = jobs.slot(self.first)?;
        let value = slot.payload.and_then(decode).ok_or(Fault::InvalidState)?;
        *self = self.rest(slot.next).ok_or(Fault::InvalidState)?;
        Ok(Some(value))
    }

    fn append<E>(&mut self, slots: &mut [JobSlot], other: Self) -> Result<(), Fault<E>> {
        if self.count == 0 {
            *self = other;
            return Ok(());
        }
        let count = self.count.checked_add(other.count).ok_or(Fault::Overflow)?;
        let last = slots.get_mut(index(self.last)?).ok_or(Fault::Capacity)?;
        if self.last == other.last || last.next.is_some() || last.payload.is_none() {
            return Err(Fault::InvalidState);
        }
        last.next = Some(other.first);
        self.last = other.last;
        self.count = count;
        Ok(())
    }

    fn selection<'a, E>(
        &mut self,
        slots: &'a mut [JobSlot],
        owner: ObjectId,
        result: Settlement,
    ) -> Result<(&'a mut Queued, RealmTarget), Fault<E>> {
        let slot = slots.get_mut(index(self.first)?).ok_or(Fault::Capacity)?;
        let Some(Payload::Job(queued)) = &mut slot.payload else {
            return Err(Fault::InvalidState);
        };
        let (source, target) = match queued.job {
            Job::Reaction { promise, reactions } => {
                (promise, reactions.selected(result).realm_target(promise))
            }
            Job::ImportReaction(reaction) => (reaction.evaluation, RealmTarget::Direct(owner)),
            Job::Thenable { .. } | Job::Import(_) | Job::Imported { .. } => {
                return Err(Fault::InvalidState);
            }
        };
        if source != owner {
            return Err(Fault::InvalidState);
        }
        *self = self.rest(slot.next).ok_or(Fault::InvalidState)?;

        Ok((queued, target))
    }

    fn rest(self, next: Option<u32>) -> Option<Self> {
        let count = self.count.checked_sub(1)?;
        if count == 0 {
            return (self.first == self.last && next.is_none()).then_some(Self::EMPTY);
        }
        Some(Self {
            first: next?,
            last: self.last,
            count,
        })
    }
}

fn initialize_free<H>(
    host: &H,
    budget: &mut Budget,
    slots: &mut [JobSlot],
    old: usize,
) -> Result<Option<u32>, Fault<H::Error>>
where
    H: Host,
{
    let mut free = None;
    for (index, slot) in slots.iter_mut().enumerate().skip(old).rev() {
        budget.check(host)?;
        *slot = JobSlot {
            payload: None,
            next: free,
        };
        free = Some(u32::try_from(index).map_err(|_| Fault::Overflow)?);
    }
    Ok(free)
}

fn index<E>(slot: u32) -> Result<usize, Fault<E>> {
    usize::try_from(slot).map_err(|_| Fault::Overflow)
}
