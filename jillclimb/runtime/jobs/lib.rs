//! Promise internal slots and the realm's FIFO of Promise jobs (ECMA-262 §27.5).
//! All guest calls, including property accessors, run on the VM stack.
#![no_std]

#[expect(
    clippy::inline_modules,
    reason = "seal request ownership in this single-source crate"
)]
mod authority {
    pub trait Edits<K> {}
    impl<K> Edits<K> for super::Standalone {}
    impl<K> Edits<K> for super::Stored<K> {}
}

use core::future::Future;
use core::num::{NonZeroU32, NonZeroU64};
use core::ops::{Deref, DerefMut};
use core::pin::pin;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use climb_identity::{CompactStamp, Registration};
use jillclimb_date::Time;
use jillclimb_gc::{Gc, RequestIndices, Space};
use jillclimb_heap_storage::Metered;
use jillclimb_module_owner::ScriptOrModule;
use jillclimb_policy::{Budget, Fault, Host, Resource, live};
use jillclimb_promise_elements::Element;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ModuleName, ObjectId, RealmId, Value};

const DISPOSING: u8 = 9;

/// Permanent sources for queue registrations and consecutive storage rows.
/// Growth spends row numbers without consuming registration stamps.
pub struct RequestArenas {
    registrations: climb_identity::Issuer,
    rows: AtomicU64,
}

impl RequestArenas {
    pub const fn new() -> Self {
        Self {
            registrations: climb_identity::Issuer::new(),
            rows: AtomicU64::new(u64::MAX),
        }
    }
}

impl Default for RequestArenas {
    fn default() -> Self {
        Self::new()
    }
}

/// Implement only for a service's private key. Stored links can be
/// copied, so the service must keep their mutable use at the live owner.
/// The standalone key `()` deliberately has no such implementation.
pub trait StoredRequestKey: Copy {}

pub trait JobHost: Host {
    /// Private authority for generator links and live promise queue operations.
    /// Standalone job services use `()` here and `Standalone` for links.
    type RequestOwner;
    type JobBuffer: AsRef<[JobSlot]> + AsMut<[JobSlot]> + Send + Sync;

    /// Supply a permanent issuer for queues that survive moves and arena growth.
    fn request_arenas() -> &'static RequestArenas;

    fn job_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::JobBuffer, Self::Error>> + Send;
}

/// Borrow the resolver through a complete callback walk. Its future
/// must stay transferable with the rest of the interpreter.
pub trait RealmSelector<H: Host> {
    fn select(
        &mut self,
        host: &H,
        budget: &mut Budget,
        target: RealmTarget,
    ) -> impl Future<Output = Result<RealmId, Fault<H::Error>>> + Send;
}

/// Reactions waiting for a promise and ready jobs share one arena. The
/// promise owns a list of dormant reactions. Settlement appends the whole
/// list to the FIFO after checking the job quota, without allocation.
/// Async generators keep separate FIFOs of requests in the same storage.
/// Helpers borrow a dynamically sized view. They cannot swap the queue
/// out from under a source capture or a pending settlement.
pub struct Jobs<H: JobHost, Marker: ?Sized = [()]> {
    slots: Metered<H::JobBuffer>,
    rows: Rows,
    free: Option<SlotId>,
    ready: List,
    pending: Publication,
    selected: Option<(u32, HeadId)>,
    arena: Option<RequestIndices>,
    _marker: Marker,
}

/// Only the owner can move the entire queue.
pub struct OwnedJobs<H: JobHost>(Jobs<H, [(); 0]>);

impl<H: JobHost> OwnedJobs<H> {
    pub const fn new() -> Self {
        Self(Jobs {
            slots: Metered::empty(),
            rows: Rows::EMPTY,
            free: None,
            ready: List::EMPTY,
            pending: Publication::Idle,
            selected: None,
            arena: None,
            _marker: [],
        })
    }

    /// Promise jobs inherit the active script when enqueued. An import
    /// request already carries a referrer and never joins this pending list.
    pub const fn capture(&mut self) -> Result<Capturing<'_, H>, Fault<H::Error>> {
        self.0.pending.interrupt();
        if !matches!(self.0.pending, Publication::Idle) {
            return Err(Fault::InvalidState);
        }
        self.0.pending = Publication::Active(List::EMPTY);
        Ok(Capturing(&mut self.0))
    }
}

impl<H: JobHost> Jobs<H> {
    pub const fn ready(&self) -> u32 {
        self.ready.count
    }

    pub const fn needs_source(&self) -> bool {
        match self.pending {
            Publication::Idle => false,
            Publication::Active(list) | Publication::Interrupted(list) => list.count != 0,
        }
    }

    pub async fn publish(
        &mut self,
        host: &H,
        budget: &mut Budget,
        origin: Option<ScriptOrModule>,
    ) -> Result<(), Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        let (pending, next) = match self.pending {
            Publication::Active(list) => (list, Publication::Active(List::EMPTY)),
            // A lost issuing turn cannot be replaced by a new authority.
            Publication::Interrupted(list) if origin.is_none() => (list, Publication::Idle),
            Publication::Interrupted(_) | Publication::Idle => return Err(Fault::InvalidState),
        };
        if pending.count == 0 {
            return Err(Fault::InvalidState);
        }
        let slots = self.slots.write_funded(host, budget)?;
        let mut list = pending;
        while list.count != 0 {
            let slot = self.rows.write(slots, index(list.first)?)?;
            budget.charge_fuel(host, 1).await?;
            match &mut slot.payload.work {
                Work::Reaction(_, _, _, source)
                | Work::Thenable(_, _, _, source)
                | Work::ImportReaction(_, source) => *source = origin,
                Work::Free
                | Work::Request(..)
                | Work::Imported(..)
                | Work::Import(..)
                | Work::Dormant(..)
                | Work::DormantImport(..) => return Err(Fault::InvalidState),
            }
            list = list.rest(slot.payload.next).ok_or(Fault::InvalidState)?;
        }
        budget.check(host)?;
        self.ready.append(self.rows, slots, pending)?;
        self.pending = next;
        Ok(())
    }

    /// The charged extent also determines snapshot size and future growth.
    pub const fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    pub const fn ready_jobs(&self) -> Ready<'_, H> {
        Ready {
            list: self.ready,
            jobs: self,
        }
    }

    /// Interrupted rewrites retain storage but revoke every row.
    fn live_capacity<E>(&self) -> Result<usize, Fault<E>> {
        let capacity = self.capacity();
        if capacity != 0 {
            self.rows.row(0)?;
        }
        Ok(capacity)
    }

    pub fn gc_len(&self) -> jillclimb_gc::Result<usize> {
        self.live_capacity()
    }

    /// Ready and unpublished jobs are roots. Dormant lists belong to promises
    /// and pending generator requests belong to the generator.
    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result<JobTrace<'_, H>> {
        let key = gc.bind_jobs(self.gc_len()?, self.indices())?;
        self.roots(gc)?;
        Ok(JobTrace { jobs: self, key })
    }

    fn roots(&self, gc: &mut Gc<'_>) -> jillclimb_gc::Result<(Publication, List)> {
        let pending = match self.pending {
            Publication::Idle => Publication::Idle,
            Publication::Active(mut list) => {
                list.gc(gc)?;
                Publication::Active(list)
            }
            Publication::Interrupted(mut list) => {
                list.gc(gc)?;
                Publication::Interrupted(list)
            }
        };
        let mut ready = self.ready;
        ready.gc(gc)?;
        Ok((pending, ready))
    }

    fn relocate(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> jillclimb_gc::Result {
        self.slots.check_payer(budget)?;
        let (pending, ready) = self.roots(gc)?;
        let mut arena = self.arena;
        if let Some(table) = &mut arena {
            *table = gc.request_links(*table)?;
        }
        let slots = self.slots.write_funded(gc.cancellation(), budget)?;
        self.selected = None;
        // The first in-place rewrite invalidates the old links. Withhold
        // row access until every payload, free link and refund agrees.
        let rows = self.rows;
        let mut omitted = 0usize;
        let mut len = 0usize;
        for old in 0..slots.len() {
            gc.check()?;
            let id = u32::try_from(old).map_err(|_| Fault::Overflow)?;
            let mut payload = rows.read(slots, old)?.payload;
            if let Some(target) = gc.mapped(Space::Job, id)? {
                if index(target)? != len {
                    return Err(Fault::InvalidState);
                }
                payload.gc(gc)?;
                // Only the guest payload moves. Every position retains
                // its admitted identity, including the new free tail.
                rows.write(slots, len)?.payload = payload;
                self.rows = Rows::EMPTY;
                len = len.checked_add(1).ok_or(Fault::Overflow)?;
            } else if matches!(payload.work, Work::Request(..)) {
                omitted = omitted.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        let mut free = None;
        for i in (len..slots.len()).rev() {
            gc.check()?;
            rows.write(slots, i)?.payload = Payload::free(free);
            self.rows = Rows::EMPTY;
            free = Some(SlotId::new(u32::try_from(i).map_err(|_| Fault::Overflow)?)?);
        }
        if omitted != 0 {
            budget.release(live::Jobs, omitted)?;
        }
        self.rows = rows;
        self.free = free;
        self.arena = arena;
        self.pending = pending;
        self.ready = ready;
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
        for (pos, slot) in self.slots.read()?.iter().enumerate() {
            input.check()?;
            self.rows.check(slot, pos)?;
            if let Some(job) = slot.payload.ready() {
                check(input, job)?;
            } else if let Some((record, ..)) = slot.payload.head() {
                check(input, record.job(RealmId::PRIMARY))?;
            }
        }
        Ok(())
    }

    /// Ensure space for a reaction or a thenable. No promise borrow is needed
    /// during suspension. Both buffers count against peak memory during growth.
    pub async fn reserve(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        self.slots.check_payer(budget)?;
        let old = self.live_capacity()?;
        if self.free.is_some() {
            return Ok(());
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let required = old.checked_add(1).ok_or(Fault::Overflow)?;
        let count = budget.growth::<JobSlot, H::Error>(old, required, bound)?;
        let old_bytes = old
            .checked_mul(size_of::<JobSlot>())
            .ok_or(Fault::Overflow)?;
        budget.charge_fuel(host, count).await?;
        let (mut replacement, mut memory) =
            pin!(Metered::reserve(host, budget, count, || host.job_buffer(count))).await?;
        let slots = replacement.write_funded(host, &mut memory)?;
        let previous = self.slots.write_funded(host, &mut memory)?;
        let rows = Rows::issue(count, self.rows.issuer.unwrap_or_else(H::request_arenas))?;
        for pos in 0..old {
            memory.check(host)?;
            self.rows.read(previous, pos)?;
            *slots.get_mut(pos).ok_or(Fault::Capacity)? = rows.empty(pos, None)?;
        }
        let free = initialize_free(host, &mut memory, rows, slots, old)?;
        let prefix = slots.get_mut(..old).ok_or(Fault::Capacity)?;
        memory.check(host)?;
        let charge = memory.prepare_replacement(old_bytes)?;
        // The original borrow has exactly the admitted capacity. No host
        // code or refund check may intervene after we take a live row.
        for (source, target) in previous.iter_mut().zip(prefix) {
            target.payload = core::mem::take(source).payload;
        }
        self.rows = rows;
        self.free = free;
        charge.install(&mut self.slots, replacement);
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
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = ()>,
    {
        self.enqueue_then(host, budget, promise, reactions, realm)
    }

    fn enqueue_then(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        reactions: Reactions,
        realm: RealmId,
    ) -> Result<(), Fault<H::Error>> {
        let job = Job::Reaction {
            promise: promise.id(),
            reactions,
            realm,
            source: None,
        };
        self.attach(host, budget, promise, job)
    }

    fn attach(
        &mut self,
        host: &H,
        budget: &mut Budget,
        source: &mut Promise,
        job: Job,
    ) -> Result<(), Fault<H::Error>> {
        let Some((list, handled)) = source.state.reactions() else {
            budget.check(host)?;
            return Err(Fault::InvalidState);
        };
        self.insert(host, budget, job, list)?;
        *handled = true;
        Ok(())
    }

    /// Stage the job realm only when the outcome is known. These fields
    /// are private scratch while the reactions are dormant. A failed or
    /// dropped preparation publishes no jobs. A retry replaces every field.
    pub fn prepare_settlement(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: Promise,
        pair: Resolver,
        result: Settlement,
        mut select: impl FnMut(RealmTarget) -> Result<RealmId, Fault<H::Error>>,
    ) -> Result<SettlementPlan<'_, H>, Fault<H::Error>> {
        let claimed = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        let list = claimed.reactions;
        let mut count = 0;
        let mut realm = RealmId::PRIMARY;
        if list.ticket.is_some() {
            let slots = self.slots.write_funded(host, budget)?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            let (mut list, _) = list.dormant_head(self.rows, slots, claimed.pair.promise)?;
            count = list.count;
            while list.count != 0 {
                let (selection, target) =
                    list.selection(self.rows, slots, claimed.pair.promise, result, &mut realm)?;
                selection.stage(select(target)?)?;
            }
        }
        Ok(SettlementPlan {
            count,
            realm,
            jobs: self,
            claimed,
            result,
        })
    }

    /// The asynchronous selector can park on a single reaction or in
    /// the middle of a callback chain. No queue links change until commit.
    pub async fn prepare_settlement_async(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: Promise,
        pair: Resolver,
        result: Settlement,
        mut selector: impl RealmSelector<H> + Send,
    ) -> Result<SettlementPlan<'_, H>, Fault<H::Error>> {
        let claimed = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        let list = claimed.reactions;
        let mut count = 0;
        let mut realm = RealmId::PRIMARY;
        if list.ticket.is_some() {
            let slots = self.slots.write_funded(host, budget)?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            let (mut list, _) = list.dormant_head(self.rows, slots, claimed.pair.promise)?;
            count = list.count;
            while list.count != 0 {
                let (selection, target) =
                    list.selection(self.rows, slots, claimed.pair.promise, result, &mut realm)?;
                selection.stage(pin!(selector.select(host, budget, target)).await?)?;
            }
        }
        Ok(SettlementPlan {
            count,
            realm,
            jobs: self,
            claimed,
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
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = ()>,
    {
        self.enqueue_adopt(host, budget, promise, pair, thenable, then)
    }

    fn enqueue_adopt(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        pair: Resolver,
        thenable: ObjectId,
        then: Callback,
    ) -> Result<(), Fault<H::Error>> {
        let Claimed {
            pair,
            reactions,
            handled,
        } = promise.claimed(pair).ok_or(Fault::InvalidState)?;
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
            Job::Thenable {
                resolver,
                thenable,
                then,
                source: None,
            },
            None,
        )?;
        promise.state = State::Pending {
            pair: resolver,
            reactions,
            phase: Phase::Queued(Owner::Thenable),
            handled,
        };
        Ok(())
    }

    /// After consuming the load, append its result behind the jobs scheduled
    /// by module evaluation. Reactions attached in the meantime stay dormant.
    pub fn imported(
        &mut self,
        _owner: &H::RequestOwner,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        result: Result<ObjectId, Value>,
    ) -> Result<(), Fault<H::Error>> {
        let job = Job::Imported {
            promise: promise.id(),
            result,
        };
        let phase = promise
            .phase(Phase::Queued(Owner::Import))
            .ok_or(Fault::InvalidState)?;
        self.insert(host, budget, job, None)?;
        *phase = Phase::Queued(Owner::Imported);
        Ok(())
    }

    /// `ContinueDynamicImport` uses an internal reaction even if the
    /// evaluation promise has settled. Only its result can release the pair.
    pub fn await_import(
        &mut self,
        _owner: &H::RequestOwner,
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
            Job::ImportReaction {
                reaction,
                source: None,
            },
        )?;
        *phase = Phase::Queued(Owner::ImportReaction);
        Ok(())
    }

    /// Inspect a job while preparing any required host storage.
    pub fn peek(&self) -> Result<Option<Job>, Fault<H::Error>> {
        self.ready_jobs().read()
    }

    /// A raw job describes work. Only this queue may issue its receipt.
    /// Invalidate that receipt on removal or relocation, even if the
    /// next head has identical payload bytes.
    pub fn select(&mut self) -> Result<Option<SelectedHead>, Fault<H::Error>> {
        let Some(job) = self.peek()? else {
            return Ok(None);
        };
        let origin = match self.selected_head() {
            Some(origin) => origin,
            None => {
                let origin = HeadId(
                    H::request_arenas()
                        .registrations
                        .issue()
                        .ok_or(Fault::Overflow)?,
                );
                self.selected = Some((self.ready.first, origin));
                origin
            }
        };
        Ok(Some(SelectedHead { origin, job }))
    }

    /// The currently eligible cell must still be the one that was selected.
    fn selected_head(&self) -> Option<HeadId> {
        let (first, origin) = self.selected?;
        let head = self.ready;
        (head.count != 0 && head.first == first).then_some(origin)
    }

    const fn retire(&mut self, rest: List) {
        self.selected = None;
        self.ready = rest;
    }

    /// Dequeue a prepared reaction or module request. Delivery of a
    /// resolving pair goes through `PromiseEdit::issue` instead. Preparation
    /// can suspend, so compare the writable head before releasing job quota.
    pub fn dispatch(
        &mut self,
        _: &H::RequestOwner,
        owner: &QueueOwner,
        host: &H,
        budget: &mut Budget,
        prepared: Dispatch,
    ) -> Result<(), Fault<H::Error>> {
        owner.check(self)?;
        budget.check(host)?;
        if self.ready.count == 0
            || matches!(
                prepared,
                Dispatch::Reaction(QueuedReaction {
                    reactions: Reactions::Dispose(_),
                    ..
                })
            )
        {
            return Err(Fault::InvalidState);
        }
        let origin = self.selected_head().ok_or(Fault::InvalidState)?;
        let ((), rest) = self.take(host, budget, self.ready, |payload| {
            (SelectedHead {
                origin,
                job: payload.ready()?,
            }
            .dispatch()?
                == prepared)
                .then_some(())
        })?;
        self.retire(rest);
        Ok(())
    }

    /// Standalone job queues have no heap resolving pairs to synchronize.
    pub fn pop(&mut self, host: &H, budget: &mut Budget) -> Result<Option<Job>, Fault<H::Error>>
    where
        H: JobHost<RequestOwner = ()>,
    {
        budget.check(host)?;
        if self.ready.count == 0 {
            return Ok(None);
        }
        let (job, rest) = self.take(host, budget, self.ready, Payload::ready)?;
        self.retire(rest);
        Ok(Some(job))
    }

    /// Charge a queued generator request until its capability is taken for
    /// settlement. Only ready Promise jobs count towards `ready()`.
    pub fn push_request<K>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests<K>,
        request: Request,
    ) -> Result<(), Fault<H::Error>>
    where
        K: authority::Edits<H::RequestOwner>,
    {
        self.slots.check_payer(budget)?;
        let mut quota = budget.reserve(host, live::Jobs, 1)?;
        self.link_request(host, &mut quota, owner, requests, request)?;
        quota.keep();
        Ok(())
    }

    const fn indices(&self) -> Option<RequestIndices> {
        self.arena
    }

    fn request_arena(&self) -> Result<RequestIndices, Fault<H::Error>> {
        match self.arena {
            Some(arena) => Ok(arena),
            None => H::request_arenas()
                .registrations
                .issue()
                .map(RequestIndices::initial)
                .ok_or(Fault::Overflow),
        }
    }

    fn link_request<K>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests<K>,
        request: Request,
    ) -> Result<(), Fault<H::Error>> {
        let mut list = requests.list(self)?;
        let arena = self.request_arena()?;
        self.link(host, budget, Insertion::Request(owner, request, &mut list))?;
        self.arena = Some(arena);
        requests.0 = Some((arena, list));
        Ok(())
    }

    pub fn first_request<K>(
        &self,
        owner: ObjectId,
        requests: &Requests<K>,
    ) -> Result<Option<Request>, Fault<H::Error>> {
        let mut list = requests.list(self)?;
        list.next(self, |v| v.request(owner))
    }

    pub fn pop_request<K>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests<K>,
    ) -> Result<Request, Fault<H::Error>>
    where
        K: authority::Edits<H::RequestOwner>,
    {
        let list = requests.list(self)?;
        let (request, rest) = self.take(host, budget, list, |v| v.request(owner))?;
        if rest.count == 0 {
            requests.0 = None;
        } else if let Some((_, links)) = &mut requests.0 {
            *links = rest;
        }
        Ok(request)
    }

    fn slot(&self, id: u32) -> Result<&JobSlot, Fault<H::Error>> {
        let slots = self.slots.read()?;
        if slots.is_empty() {
            return Err(Fault::InvalidState);
        }
        self.rows.read(slots, index(id)?)
    }

    fn take<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        list: List,
        decode: impl FnOnce(Payload) -> Option<T>,
    ) -> Result<(T, List), Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        self.live_capacity()?;
        budget.check_charge(host, Resource::Fuel, 1)?;
        let head = list.first;
        let slots = self.slots.write_funded(host, budget)?;
        if slots.is_empty() {
            return Err(Fault::InvalidState);
        }
        let slot = self.rows.write(slots, index(head)?)?;
        let position = SlotId::new(head)?;
        let item = decode(slot.payload).ok_or(Fault::InvalidState)?;
        let rest = list.rest(slot.payload.next).ok_or(Fault::InvalidState)?;
        budget.charge(host, Resource::Fuel, 1)?;
        budget.release(live::Jobs, 1)?;
        slot.payload = Payload::free(self.free);
        self.free = Some(position);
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
    ) -> Result<OwnedJobs<H>, SnapshotError<H::Error, R::Error>>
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
            input.reprice_store::<PreviousSlot<RealmId>, JobSlot>(budget, capacity)?;
        } else if input.legacy_storage() {
            input.reprice_store::<PreviousSlot<JobContext>, JobSlot>(budget, capacity)?;
        } else {
            input.require_store::<JobSlot>(budget, capacity)?;
        }
        input.check()?;
        let mut quota = budget.reserve(host, live::Jobs, total)?;
        let mut memory = quota.reserve(host, live::MemoryBytes, 0)?;
        let mut jobs = OwnedJobs::new();
        if capacity != 0 {
            jobs.slots =
                pin!(Metered::extend(host, &mut memory, capacity, || host.job_buffer(capacity)))
                    .await?;
            jobs.rows = Rows::issue(capacity, H::request_arenas())?;
            let slots = jobs.0.slots.write_funded(host, &mut memory)?;
            jobs.0.free = initialize_free(host, &mut memory, jobs.0.rows, slots, 0)?;
        }
        // A raw restore must not inherit or borrow an existing queue.
        if capacity != 0 {
            jobs.arena = Some(jobs.request_arena()?);
        }
        let mut staged = Restore {
            bound: false,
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
        job: Job,
        dormant: Option<&mut Chain>,
    ) -> Result<(), Fault<H::Error>> {
        self.slots.check_payer(budget)?;
        let mut quota = budget.reserve(host, live::Jobs, usize::from(dormant.is_none()))?;
        self.link(host, &mut quota, Insertion::Job(job, dormant))?;
        quota.keep();
        Ok(())
    }

    fn link(
        &mut self,
        host: &H,
        budget: &mut Budget,
        incoming: Insertion<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let head = self.free.ok_or(Fault::Capacity)?.index();
        let slots = self.slots.write_funded(host, budget)?;
        let pos = index(head)?;
        let free = self.rows.read(slots, pos)?;
        let Payload {
            work: Work::Free,
            next,
        } = free.payload
        else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        let (payload, list) = match incoming {
            Insertion::Job(job, None) => {
                let list = match job {
                    Job::Import(_) | Job::Imported { .. } => &mut self.ready,
                    Job::Reaction { .. } | Job::Thenable { .. } | Job::ImportReaction { .. } => {
                        self.pending.destination(&mut self.ready)?
                    }
                };
                (Payload::job(job, None), list)
            }
            Insertion::Job(job, Some(chain)) => {
                chain.register(self.rows, slots, head, job)?;
                self.free = next;
                return Ok(());
            }
            Insertion::Request(owner, request, list) => {
                if list.count != 0 {
                    let last = self.rows.read(slots, index(list.last)?)?;
                    if !matches!(last.payload.work, Work::Request(id, ..) if id == owner) {
                        return Err(Fault::InvalidState);
                    }
                }
                (Payload::queued(owner, request), list)
            }
        };
        list.append(
            self.rows,
            slots,
            List {
                first: head,
                last: head,
                count: 1,
            },
        )?;
        let free = self.rows.write(slots, pos)?;
        free.payload = payload;
        self.free = next;
        Ok(())
    }
}

impl<H: JobHost> Deref for OwnedJobs<H> {
    type Target = Jobs<H>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<H: JobHost> DerefMut for OwnedJobs<H> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.pending.interrupt();
        &mut self.0
    }
}

impl<H: JobHost> Default for OwnedJobs<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// A charged job stays reachable even if the issuing turn stops before
/// publication. Only explicit publication can release an interrupted batch.
enum Publication {
    Idle,
    Active(List),
    Interrupted(List),
}

impl Publication {
    /// A new exclusive borrow of the owner ends the turn even if the
    /// caller forgot its capture guard. Keep any charged batch available
    /// for explicit publication without a new referrer.
    const fn interrupt(&mut self) {
        if let Self::Active(list) = *self {
            *self = if list.count == 0 {
                Self::Idle
            } else {
                Self::Interrupted(list)
            };
        }
    }

    const fn destination<'a, E>(
        &'a mut self,
        ready: &'a mut List,
    ) -> Result<&'a mut List, Fault<E>> {
        match self {
            Self::Idle => Ok(ready),
            Self::Active(list) => Ok(list),
            Self::Interrupted(_) => Err(Fault::InvalidState),
        }
    }
}

/// Keep every admitted row in place from root selection through relocation.
/// One payer can own several queues with identical capacities.
#[must_use]
pub struct JobTrace<'a, H: JobHost> {
    jobs: &'a mut Jobs<H>,
    key: jillclimb_gc::TraceKey,
}

impl<H: JobHost> JobTrace<'_, H> {
    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        self.key.visit(id, gc, |gc| {
            let mut payload = self
                .jobs
                .rows
                .read(self.jobs.slots.read()?, index(id)?)?
                .payload;
            payload.gc(gc)
        })
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> jillclimb_gc::Result {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.jobs.relocate(gc, budget)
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
        self.0.pending.interrupt();
    }
}

/// Holds exclusive access to the staged reactions until the heap and
/// queue can commit together. No callback or suspension may intervene.
pub struct SettlementPlan<'a, H: JobHost> {
    jobs: &'a mut Jobs<H>,
    claimed: Claimed,
    count: u32,
    /// The dormant head retains the authoritative list count until commit.
    /// Keep its selected realm here. Later cells have their own scratch.
    realm: RealmId,
    result: Settlement,
}

impl<H: JobHost> SettlementPlan<'_, H> {
    pub const fn id(&self) -> ObjectId {
        self.claimed.pair.promise
    }

    /// The precise value the live destination must admit before publication.
    pub const fn value(&self) -> Value {
        match self.result {
            Settlement::Fulfilled(value) | Settlement::Rejected(value) => value,
        }
    }

    /// The plan borrows its jobs, but the heap can change before commit.
    /// A claim may already be published after guest reentry. In either
    /// case, the selection must still cover every live reaction.
    pub fn commit_to(
        self,
        _owner: &H::RequestOwner,
        host: &H,
        budget: &mut Budget,
        edit: PromiseEdit<'_, H::RequestOwner>,
    ) -> Result<(), Fault<H::Error>> {
        if let Some(owner) = edit.1 {
            owner.check(self.jobs)?;
        }
        let destination = edit.0;
        let mut current = *destination;
        let pair = self.claimed.pair;
        current.claim(pair);
        if current.claimed(pair).as_ref() != Some(&self.claimed) {
            return Err(Fault::InvalidState);
        }
        *destination = self.publish(host, budget)?;
        Ok(())
    }

    /// Only standalone queues may return a detached result. Heap queues
    /// publish the settled state in the live slot that owns the reactions.
    pub fn commit(self, host: &H, budget: &mut Budget) -> Result<Promise, Fault<H::Error>>
    where
        H: JobHost<RequestOwner = ()>,
    {
        self.publish(host, budget)
    }

    fn publish(self, host: &H, budget: &mut Budget) -> Result<Promise, Fault<H::Error>> {
        let Claimed {
            pair,
            reactions,
            handled,
        } = self.claimed;
        let count = usize::try_from(self.count).map_err(|_| Fault::Overflow)?;
        self.jobs.slots.check_payer(budget)?;
        let mut quota = budget.reserve(host, live::Jobs, count)?;
        if count != 0 {
            let slots = self.jobs.slots.write_funded(host, &mut quota)?;
            if slots.is_empty() {
                return Err(Fault::InvalidState);
            }
            quota.check(host)?;
            let (reactions, mut first) =
                reactions.dormant_head(self.jobs.rows, slots, pair.promise)?;
            if reactions.count != self.count {
                return Err(Fault::InvalidState);
            }
            if let Job::Reaction { realm, .. } = &mut first {
                *realm = self.realm;
            }
            let pos = index(reactions.first)?;
            self.jobs
                .pending
                .destination(&mut self.jobs.ready)?
                .append(self.jobs.rows, slots, reactions)?;
            // The same exclusive slice already resolved this cell.
            let slot = self.jobs.rows.write(slots, pos)?;
            slot.payload = Payload::job(first, slot.payload.next);
        }
        quota.keep();
        Ok(Promise {
            state: State::Settled {
                pair,
                result: self.result,
                handled,
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Promise {
    state: State,
}

impl Promise {
    pub const fn new(id: ObjectId) -> (Self, Resolver) {
        let pair = Resolver {
            promise: id,
            round: 0,
        };
        let state = State::pending(pair, Phase::Open, false);
        (Self { state }, pair)
    }

    /// No resolving functions exist while the disposer looks up and
    /// invokes return. The result is not yet visible to guest code.
    pub const fn unpublished_disposal(id: ObjectId) -> Self {
        Self {
            state: State::PreparingDisposal(id),
        }
    }

    /// Record an atomic wait on a fresh intrinsic promise. Both
    /// stores publish in order, with the buffer first and the resolver last.
    pub const fn waiting(id: ObjectId, waiter: Waiter) -> Option<Self> {
        let Some(state) = State::waiting(id, waiter, false) else {
            return None;
        };
        Some(Self { state })
    }

    pub const fn waiter(self) -> Option<Waiter> {
        if let State::Waiting { waiter, .. } = self.state {
            Some(waiter)
        } else {
            None
        }
    }

    /// Propose the state after a wake. Only the live registration owns
    /// a timeout charge. A copied observation cannot release it.
    pub fn woken(self, pair: Resolver) -> Option<Self> {
        let State::Waiting {
            reactions, handled, ..
        } = self.state
        else {
            return None;
        };
        if self.pair() != pair {
            return None;
        }
        Some(Self {
            state: State::Pending {
                pair,
                phase: Phase::Open,
                reactions,
                handled,
            },
        })
    }

    /// A fresh, settled intrinsic promise with no reactions. Only undefined
    /// can fulfill it here, so a thenable can never bypass assimilation.
    pub const fn completed(id: ObjectId, result: Result<(), Value>) -> Self {
        let (mut promise, pair) = Self::new(id);
        let result = match result {
            Ok(()) => Settlement::Fulfilled(Value::Undefined),
            Err(reason) => Settlement::Rejected(reason),
        };
        promise.state = State::Settled {
            pair,
            result,
            handled: false,
        };
        promise
    }

    /// Waiting and unpublished disposal promises are always in round zero.
    const fn pair(&self) -> Resolver {
        match self.state {
            State::PreparingDisposal(id) | State::Waiting { id, .. } => Resolver {
                promise: id,
                round: 0,
            },
            State::Pending { pair, .. } | State::Settled { pair, .. } => pair,
        }
    }

    /// Heap identity remains fixed as resolving rounds and queues change.
    pub const fn id(self) -> ObjectId {
        self.pair().promise
    }

    pub const fn edit(&mut self) -> PromiseEdit<'_> {
        PromiseEdit(self, None, core::marker::PhantomData)
    }

    /// A heap supplies its private key only after borrowing the live slot.
    pub const fn edit_with<'a, K>(
        &'a mut self,
        _key: &K,
        owner: &'a mut QueueOwner,
    ) -> PromiseEdit<'a, K> {
        PromiseEdit(self, Some(owner), core::marker::PhantomData)
    }

    /// Consume a resolving pair before any observable Get(then). The VM
    /// writes the slot back and reloads it after the getter, which may have
    /// attached additional reactions. Duplicate calls are ignored.
    pub fn claim(&mut self, pair: Resolver) -> bool {
        let State::Pending {
            pair: current,
            phase,
            ..
        } = &mut self.state
        else {
            return false;
        };
        if *phase != Phase::Open || *current != pair {
            return false;
        }
        *phase = Phase::Claimed;
        true
    }

    /// The new pair cannot be used until the thenable job issues its
    /// resolving functions. No stale pair can reactivate a promise.
    pub fn start_thenable(&mut self, pair: Resolver) -> bool {
        self.pair() == pair && self.release(Owner::Thenable).is_some()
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
        self.state = State::pending(self.pair(), Phase::Queued(Owner::Disposal(source)), false);
        Some(Reactions::Dispose(Disposal { output }))
    }

    /// Restore exactly one reaction from the source recorded on its output.
    pub fn link_disposal(&mut self, source: ObjectId) -> Option<Reactions> {
        let owner = Owner::Disposal(source);
        *self.phase(Phase::Unlinked(owner))? = Phase::Queued(owner);
        Some(Reactions::Dispose(Disposal { output: self.id() }))
    }

    fn release(&mut self, owner: Owner) -> Option<Resolver> {
        *self.phase(Phase::Queued(owner))? = Phase::Open;
        Some(self.pair())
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
            State::PreparingDisposal(_) | State::Pending { .. } | State::Waiting { .. } => None,
            State::Settled { result, .. } => Some(result),
        }
    }

    /// Only the active queue or a decoder can publish these private links.
    pub const fn linked(self) -> bool {
        matches!(
            self.state,
            State::Pending {
                phase: Phase::Queued(_),
                ..
            }
        ) || self.reactions().ticket.is_some()
    }

    const fn reactions(self) -> Chain {
        match self.state {
            State::Pending { reactions, .. } | State::Waiting { reactions, .. } => reactions,
            State::PreparingDisposal(_) | State::Settled { .. } => Chain::EMPTY,
        }
    }

    pub const fn dormant<H>(self, jobs: &Jobs<H>) -> Records<'_, H>
    where
        H: JobHost,
    {
        Records {
            jobs,
            cursor: ReactionCursor::Start(self.reactions()),
            owner: self.id(),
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
            State::PreparingDisposal(_) => false,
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
            pair: current,
            phase,
            reactions,
            ..
        } = &mut self.state
        else {
            return false;
        };
        if *phase != Phase::Open
            || *current != pair
            || pair.round != 0
            || reactions.ticket.is_some()
        {
            return false;
        }
        *phase = Phase::Reserved;
        true
    }

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        // A stop while visiting the state must keep its original resolver.
        let mut relocated = *self;
        let id = match &mut relocated.state {
            State::PreparingDisposal(id) | State::Waiting { id, .. } => id,
            State::Pending { pair, .. } | State::Settled { pair, .. } => &mut pair.promise,
        };
        *id = gc.object(*id)?;
        match &mut relocated.state {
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
            State::PreparingDisposal(_) => Ok(()),
            State::Settled { result, .. } => result.gc(gc),
        }?;
        *self = relocated;
        Ok(())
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
        self.pair().write_snapshot(out)?;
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
            State::PreparingDisposal(_)
            | State::Pending {
                phase: Phase::Claimed,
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
            0 => State::pending(pair, Phase::Open, handled),
            1 if pair.round != 0 => State::pending(pair, Phase::Unlinked(Owner::Thenable), handled),
            4 if pair.round == 0 => State::pending(pair, Phase::Unlinked(Owner::Import), handled),
            7 if pair.round == 0 => State::pending(pair, Phase::Unlinked(Owner::Imported), handled),
            8 if pair.round == 0 => {
                State::pending(pair, Phase::Unlinked(Owner::ImportReaction), handled)
            }
            DISPOSING if pair.round == 0 && !input.legacy_disposal() => {
                let source = ObjectId::new(input.named_u32("disposal_source")?);
                if source == pair.promise {
                    return Err(SnapshotError::Invalid);
                }
                State::pending(pair, Phase::Unlinked(Owner::Disposal(source)), handled)
            }
            2 => {
                let value = input.named_value("result")?;
                if value == Value::Object(pair.promise) {
                    return Err(SnapshotError::Invalid);
                }
                State::Settled {
                    pair,
                    result: Settlement::Fulfilled(value),
                    handled,
                }
            }
            3 => State::Settled {
                pair,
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
        Ok(Self { state })
    }

    /// Every queued pair must have been linked and no getter may
    /// still be active at a checkpoint.
    pub fn valid_idle(self, id: ObjectId, spent_fuel: usize) -> bool {
        // Retired resolver pairs need not remain on the heap. Each completed
        // round popped one job, and one queued round can still await its pop.
        if self.pair().round.saturating_sub(1) > u32::try_from(spent_fuel).unwrap_or(u32::MAX) {
            return false;
        }
        self.id() == id
            && match self.state {
                State::Settled { .. } => true,
                State::Pending {
                    phase: Phase::Open | Phase::Queued(_),
                    reactions,
                    handled,
                    ..
                }
                | State::Waiting {
                    reactions, handled, ..
                } => handled == (reactions.ticket.is_some()),
                State::PreparingDisposal(_) | State::Pending { .. } => false,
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

    fn claimed(self, pair: Resolver) -> Option<Claimed> {
        if self.pair() != pair {
            return None;
        }
        match self.state {
            State::Pending {
                reactions,
                phase: Phase::Claimed,
                handled,
                ..
            } => Some(Claimed {
                pair,
                reactions,
                handled,
            }),
            State::PreparingDisposal(_)
            | State::Pending { .. }
            | State::Waiting { .. }
            | State::Settled { .. } => None,
        }
    }
}

/// Only operations preserving the resolving identity of the borrowed
/// promise are available.
pub struct PromiseEdit<'a, K = ()>(
    &'a mut Promise,
    Option<&'a mut QueueOwner>,
    core::marker::PhantomData<K>,
);

impl<K> PromiseEdit<'_, K> {
    /// A getter may already have published this claim before guest reentry.
    pub fn claim<E>(self, pair: Resolver) -> Result<(), Fault<E>> {
        if self.0.claim(pair) || self.0.claimed(pair).is_some() {
            Ok(())
        } else {
            Err(Fault::InvalidState)
        }
    }

    /// Only the queued job that owns the current pair may release it.
    /// Decode and validate the head before committing queue links or quota.
    /// The private heap key excludes copies of live promises. A
    /// standalone queue uses the unit key supplied by its caller.
    pub fn issue<H>(
        self,
        _owner: &H::RequestOwner,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        prepared: Issue,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = K>,
    {
        budget.check(host)?;
        if let Some(owner) = self.1 {
            owner.check(jobs)?;
        }
        if jobs.selected_head() != Some(prepared.origin)
            || jobs.ready.count == 0
            || prepared.resolver() != self.0.pair()
        {
            return Err(Fault::InvalidState);
        }
        let (updated, rest) = jobs.take(host, budget, jobs.ready, |payload| {
            let owner = prepared.match_head(payload.ready()?)?;
            let mut updated = *self.0;
            updated.release(owner)?;
            Some(updated)
        })?;
        jobs.retire(rest);
        *self.0 = updated;
        Ok(())
    }

    /// A private disposal reaction claims its output as it leaves the
    /// queue. Compare the entire writable head, including its context,
    /// before publishing that claim or releasing the job's quota.
    pub fn dispatch_disposal<H>(
        self,
        _key: &K,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        job: QueuedReaction,
        source: Promise,
    ) -> Result<(Promise, Resolver, Settlement), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = K>,
    {
        budget.check(host)?;
        self.1.ok_or(Fault::InvalidState)?.check(jobs)?;
        let Reactions::Dispose(disposal) = job.reactions else {
            return Err(Fault::InvalidState);
        };
        if jobs.ready.count == 0 || source.id() != job.promise {
            return Err(Fault::InvalidState);
        }
        let mut updated = *self.0;
        let (pair, outcome) = disposal
            .start(&mut updated, &source)
            .ok_or(Fault::InvalidState)?;
        let origin = jobs.selected_head().ok_or(Fault::InvalidState)?;
        let ((), rest) = jobs.take(host, budget, jobs.ready, |payload| {
            (SelectedHead {
                origin,
                job: payload.ready()?,
            }
            .dispatch()?
                == Dispatch::Reaction(job))
            .then_some(())
        })?;
        jobs.retire(rest);
        *self.0 = updated;
        Ok((updated, pair, outcome))
    }

    /// Transfer a fresh, unissued resolving pair to a module load job.
    /// The record contains only guest identities. It grants no loader access.
    fn enqueue_import<H>(
        self,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        referrer: u32,
        name: ModuleName,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = K>,
    {
        let request = Import {
            promise: self.0.id(),
            referrer,
            name,
        };
        if *self.0 != Promise::new(request.promise).0 {
            return Err(Fault::InvalidState);
        }
        QueueOwner::enqueue(self.1, jobs, |jobs| {
            jobs.insert(host, budget, Job::Import(request), None)
        })?;
        self.0.state = State::pending(self.0.pair(), Phase::Queued(Owner::Import), false);
        Ok(())
    }

    pub fn then<H>(
        self,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        reactions: Reactions,
        realm: RealmId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = K>,
    {
        QueueOwner::enqueue(self.1, jobs, |jobs| {
            jobs.enqueue_then(host, budget, self.0, reactions, realm)
        })
    }

    pub fn adopt<H>(
        self,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        pair: Resolver,
        thenable: ObjectId,
        then: Callback,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = K>,
    {
        let mut updated = *self.0;
        updated.claim(pair);
        QueueOwner::enqueue(self.1, jobs, |jobs| {
            jobs.enqueue_adopt(host, budget, &mut updated, pair, thenable, then)
        })?;
        *self.0 = updated;
        Ok(())
    }
}

impl PromiseEdit<'_> {
    /// Standalone queues have no heap captures to preserve.
    pub fn import<H>(
        self,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        referrer: u32,
        name: ModuleName,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost<RequestOwner = ()>,
    {
        self.enqueue_import(jobs, host, budget, referrer, name)
    }
}

/// Captured once after verifying the current round and its claim. Kept
/// private so a caller cannot cache this projection across guest reentry.
#[derive(Eq, PartialEq)]
struct Claimed {
    pair: Resolver,
    reactions: Chain,
    handled: bool,
}

/// Only an explicit wake can open an atomic wait. Keeping its data
/// alongside the handled flag avoids enlarging every heap slot.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// The private result has no handler list or handled bit until the
    /// disposer queues it. Attaching earlier would strand its owner.
    PreparingDisposal(ObjectId),
    Pending {
        pair: Resolver,
        reactions: Chain,
        phase: Phase,
        handled: bool,
    },
    Waiting {
        id: ObjectId,
        reactions: Chain,
        waiter: Waiter,
        handled: bool,
    },
    Settled {
        pair: Resolver,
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
            id,
            reactions: Chain::EMPTY,
            waiter,
            handled,
        })
    }

    const fn reactions(&mut self) -> Option<(Option<&mut Chain>, &mut bool)> {
        match self {
            Self::PreparingDisposal(_) => None,
            Self::Pending {
                reactions, handled, ..
            }
            | Self::Waiting {
                reactions, handled, ..
            } => Some((Some(reactions), handled)),
            Self::Settled { handled, .. } => Some((None, handled)),
        }
    }

    const fn pending(pair: Resolver, phase: Phase, handled: bool) -> Self {
        Self::Pending {
            pair,
            reactions: Chain::EMPTY,
            phase,
            handled,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Open,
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
        let mut relocated = *self;
        match &mut relocated {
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
        *self = relocated;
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
        self.promise == promise.id()
            && (self.round < promise.pair().round
                || (self.round == promise.pair().round
                    && !matches!(
                        promise.state,
                        State::PreparingDisposal(_)
                            | State::Pending {
                                phase: Phase::Queued(_) | Phase::Unlinked(_),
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
        let owner = promise.id();
        let source = evaluation.id();
        if owner == source
            || owner == namespace
            || source == namespace
            || evaluation.pair().round != 0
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

/// The callback realm and the script that enqueued a job need not agree.
/// A missing source ends the search, even during a nested checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JobContext {
    pub realm: RealmId,
    pub source: Option<ScriptOrModule>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    /// The settlement is immutable by the time the job becomes ready.
    Reaction {
        promise: ObjectId,
        reactions: Reactions,
        realm: RealmId,
        source: Option<ScriptOrModule>,
    },
    Thenable {
        resolver: Resolver,
        thenable: ObjectId,
        then: Callback,
        source: Option<ScriptOrModule>,
    },
    Import(Import),
    Imported {
        promise: ObjectId,
        result: Result<ObjectId, Value>,
    },
    ImportReaction {
        reaction: ImportReaction,
        source: Option<ScriptOrModule>,
    },
}

/// FIFO jobs that do not issue a resolving pair when removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dispatch {
    Reaction(QueuedReaction),
    Import(SelectedImport),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectedImport {
    origin: HeadId,
    request: Import,
}

/// A reaction issues no new resolving pair. Its original context stays
/// with the callback selection until the writable queue retires it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueuedReaction {
    origin: HeadId,
    promise: ObjectId,
    reactions: Reactions,
    context: JobContext,
}

impl QueuedReaction {
    pub const fn promise(&self) -> ObjectId {
        self.promise
    }

    pub const fn reactions(&self) -> Reactions {
        self.reactions
    }

    pub const fn context(&self) -> JobContext {
        self.context
    }
}

pub enum PromiseJob {
    Reaction(QueuedReaction),
    Issue(Issue),
}

impl PromiseJob {
    pub const fn context(&self) -> JobContext {
        match self {
            Self::Reaction(reaction) => reaction.context,
            Self::Issue(issue) => issue.context(),
        }
    }
}

impl Job {
    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        let mut context = self.context();
        context.realm = RealmId::new(gc.index(Space::Heap, context.realm.index())?);
        if let Some(source) = &mut context.source {
            source.gc(gc)?;
        }
        match self {
            Self::Reaction {
                promise,
                reactions,
                realm,
                source,
            } => {
                *realm = context.realm;
                *source = context.source;
                *promise = gc.object(*promise)?;
                reactions.gc(gc)?;
            }
            Self::Thenable {
                resolver,
                thenable,
                then,
                source,
            } => {
                then.realm = context.realm;
                *source = context.source;
                resolver.promise = gc.object(resolver.promise)?;
                *thenable = gc.object(*thenable)?;
                then.function = gc.object(then.function)?;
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
            Self::ImportReaction { reaction, source } => {
                *source = context.source;
                reaction.promise = gc.object(reaction.promise)?;
                reaction.evaluation = gc.object(reaction.evaluation)?;
                reaction.namespace = gc.object(reaction.namespace)?;
            }
        }
        Ok(())
    }
}

/// A FIFO receipt. The writable head must still match the description
/// exactly before the queue will release quota or issue a pair.
#[derive(Clone, Copy, Debug)]
pub struct SelectedHead {
    origin: HeadId,
    job: Job,
}

impl SelectedHead {
    pub const fn job(&self) -> Job {
        self.job
    }

    pub const fn dispatch(self) -> Option<Dispatch> {
        match self.into_promise() {
            Ok(PromiseJob::Reaction(job)) => Some(Dispatch::Reaction(job)),
            Ok(PromiseJob::Issue(_)) => None,
            Err(request) => Some(Dispatch::Import(SelectedImport {
                origin: self.origin,
                request,
            })),
        }
    }

    pub const fn prepare_issue(self) -> Option<Issue> {
        match self.into_promise() {
            Ok(PromiseJob::Issue(issue)) => Some(issue),
            Ok(PromiseJob::Reaction(_)) | Err(_) => None,
        }
    }

    /// A module request must go through the loader. All other jobs can
    /// select their reaction or resolving pair before entering a frame.
    pub const fn into_promise(self) -> Result<PromiseJob, Import> {
        let (pair, target, source) = match self.job {
            Job::Reaction {
                promise,
                reactions,
                realm,
                source,
            } => {
                return Ok(PromiseJob::Reaction(QueuedReaction {
                    origin: self.origin,
                    promise,
                    reactions,
                    context: JobContext { realm, source },
                }));
            }
            Job::Import(request) => return Err(request),
            Job::Thenable {
                resolver,
                thenable,
                then,
                source,
            } => (resolver, IssueTarget::Thenable(thenable, then), source),
            Job::Imported { promise, result } => (
                Promise::new(promise).1,
                IssueTarget::Import(ImportDelivery::Loaded(result)),
                None,
            ),
            Job::ImportReaction { reaction, source } => (
                Promise::new(reaction.promise).1,
                IssueTarget::Import(ImportDelivery::Reaction(reaction)),
                source,
            ),
        };
        Ok(PromiseJob::Issue(Issue {
            origin: self.origin,
            pair,
            target,
            source,
        }))
    }
}

impl Job {
    /// A recycled arena cell may head another promise's dormant list.
    const fn reaction_source<E>(&self) -> Result<ObjectId, Fault<E>> {
        match self {
            Self::Reaction { promise, .. } => Ok(*promise),
            Self::ImportReaction { reaction, .. } => Ok(reaction.evaluation),
            Self::Thenable { .. } | Self::Import(_) | Self::Imported { .. } => {
                Err(Fault::InvalidState)
            }
        }
    }

    pub const fn context(&self) -> JobContext {
        let (realm, source) = match *self {
            Self::Reaction { realm, source, .. } => (realm, source),
            Self::Thenable { then, source, .. } => (then.realm, source),
            Self::ImportReaction { source, .. } => (RealmId::PRIMARY, source),
            Self::Import(_) | Self::Imported { .. } => (RealmId::PRIMARY, None),
        };
        JobContext { realm, source }
    }

    /// Ordinary jobs retain their callback realm across proxy revocation.
    pub const fn realm(&self) -> RealmId {
        self.context().realm
    }
}

/// A resolver paired with the delivery selected before callback allocation.
/// The writable FIFO can come from a later host view.
pub struct Issue {
    origin: HeadId,
    pair: Resolver,
    target: IssueTarget,
    source: Option<ScriptOrModule>,
}

impl Issue {
    pub const fn resolver(&self) -> Resolver {
        self.pair
    }

    pub const fn target(&self) -> IssueTarget {
        self.target
    }

    const fn context(&self) -> JobContext {
        let realm = match self.target {
            IssueTarget::Thenable(_, then) => then.realm,
            IssueTarget::Import(_) => RealmId::PRIMARY,
        };
        JobContext {
            realm,
            source: self.source,
        }
    }

    fn match_head(self, head: Job) -> Option<Owner> {
        let actual = SelectedHead {
            origin: self.origin,
            job: head,
        }
        .prepare_issue()?;
        if self.pair != actual.pair || self.source != actual.source {
            return None;
        }
        // Numeric rejection reasons include NaNs and both signed zeros.
        let matches = match (&self.target, &actual.target) {
            (
                IssueTarget::Import(ImportDelivery::Loaded(Err(Value::Number(a)))),
                IssueTarget::Import(ImportDelivery::Loaded(Err(Value::Number(b)))),
            ) => a.to_bits() == b.to_bits(),
            _ => self.target == actual.target,
        };
        if !matches {
            return None;
        }
        Some(match self.target {
            IssueTarget::Thenable(..) => Owner::Thenable,
            IssueTarget::Import(ImportDelivery::Loaded(_)) => Owner::Imported,
            IssueTarget::Import(ImportDelivery::Reaction(_)) => Owner::ImportReaction,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum IssueTarget {
    Thenable(ObjectId, Callback),
    Import(ImportDelivery),
}

#[derive(Clone, Copy, PartialEq)]
pub enum ImportDelivery {
    Loaded(Result<ObjectId, Value>),
    Reaction(ImportReaction),
}

/// A dormant reaction has no observable callback realm yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dormant {
    Reaction {
        promise: ObjectId,
        reactions: Reactions,
    },
    ImportReaction(ImportReaction),
}

impl Dormant {
    const fn job(self, realm: RealmId) -> Job {
        match self {
            Self::Reaction { promise, reactions } => Job::Reaction {
                promise,
                reactions,
                realm,
                source: None,
            },
            Self::ImportReaction(reaction) => Job::ImportReaction {
                reaction,
                source: None,
            },
        }
    }

    fn from_job(job: Job, owner: ObjectId) -> Option<Self> {
        match job {
            Job::Reaction {
                promise, reactions, ..
            } if promise == owner => Some(Self::Reaction { promise, reactions }),
            Job::ImportReaction { reaction, .. } if reaction.evaluation == owner => {
                Some(Self::ImportReaction(reaction))
            }
            Job::Reaction { .. }
            | Job::Thenable { .. }
            | Job::Import(_)
            | Job::Imported { .. }
            | Job::ImportReaction { .. } => None,
        }
    }
}

enum Selection<'a> {
    Callback(&'a mut RealmId),
    Import,
}

impl Selection<'_> {
    fn stage<E>(self, realm: RealmId) -> Result<(), Fault<E>> {
        match self {
            Self::Callback(slot) => *slot = realm,
            Self::Import if realm != RealmId::PRIMARY => return Err(Fault::InvalidState),
            Self::Import => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
        if result.id() != self.output || !source.handled() {
            return None;
        }
        let outcome = match source.result()? {
            Settlement::Fulfilled(_) => Settlement::Fulfilled(Value::Undefined),
            Settlement::Rejected(reason) => Settlement::Rejected(reason),
        };
        let owner = Owner::Disposal(source.id());
        *result.phase(Phase::Queued(owner))? = Phase::Claimed;
        Some((result.pair(), outcome))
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
        *self = Self {
            resolve: gc.object(self.resolve)?,
            reject: gc.object(self.reject)?,
        };
        Ok(())
    }

    pub const fn selected(self, result: Settlement) -> (ObjectId, Value) {
        result.select(self.resolve, self.reject)
    }
}

/// A parked frame cannot lend its heap while a guest callback runs.
/// Bind its original pair to the heap's private process-local identity.
#[derive(Clone, Copy)]
pub struct AwaitOutput {
    owner: climb_identity::Identity,
    callbacks: Callbacks,
}

impl AwaitOutput {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        let owner = gc.cursor_owner(self.owner)?;
        let mut callbacks = self.callbacks;
        callbacks.gc(gc)?;
        *self = Self::new(owner, callbacks);
        Ok(())
    }

    pub const fn new(owner: climb_identity::Identity, callbacks: Callbacks) -> Self {
        Self { owner, callbacks }
    }

    pub fn enter(self, owner: climb_identity::Identity) -> Option<Callbacks> {
        (owner == self.owner).then_some(self.callbacks)
    }
}

impl core::fmt::Debug for AwaitOutput {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        out.debug_tuple("AwaitOutput")
            .field(&self.callbacks)
            .finish()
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
pub struct Ready<'a, H: JobHost> {
    jobs: &'a Jobs<H>,
    list: List,
}

impl<H: JobHost> Ready<'_, H> {
    pub const fn count(&self) -> u32 {
        self.list.count
    }

    pub fn read(&mut self) -> Result<Option<Job>, Fault<H::Error>> {
        self.list.next(self.jobs, Payload::ready)
    }
}

/// A promise can be copied before settlement consumes its dormant head.
/// Check that marker and the owner while keeping the queue borrowed.
pub struct Records<'a, H: JobHost> {
    jobs: &'a Jobs<H>,
    cursor: ReactionCursor,
    owner: ObjectId,
}

impl<H: JobHost> Records<'_, H> {
    pub fn count(&self) -> Result<u32, Fault<H::Error>> {
        match self.cursor {
            ReactionCursor::Start(chain) if chain.ticket.is_none() => Ok(0),
            ReactionCursor::Start(chain) => {
                let slot = self.jobs.slot(chain.first)?;
                let (list, _) = chain
                    .registered_head(self.jobs.rows, slot.payload, self.owner)
                    .ok_or(Fault::InvalidState)?;
                Ok(list.count)
            }
            ReactionCursor::Linked(list) => Ok(list.count),
        }
    }

    pub fn read(&mut self) -> Result<Option<Dormant>, Fault<H::Error>> {
        self.advance(Fault::InvalidState)
    }

    /// Distinguish an invalid dormant owner from a storage or list fault.
    pub fn read_snapshot<C>(&mut self) -> Result<Option<Dormant>, SnapshotError<H::Error, C>> {
        self.advance(SnapshotError::Invalid)
    }

    fn advance<E>(&mut self, invalid: E) -> Result<Option<Dormant>, E>
    where
        E: From<Fault<H::Error>>,
    {
        let (job, list) = match self.cursor {
            ReactionCursor::Start(chain) => {
                if chain.ticket.is_none() {
                    return Ok(None);
                }
                let slot = self.jobs.slot(chain.first)?;
                let Some((head, job)) =
                    chain.registered_head(self.jobs.rows, slot.payload, self.owner)
                else {
                    return Err(invalid);
                };
                let rest = head.rest(slot.payload.next).ok_or(Fault::InvalidState)?;
                (job, rest)
            }
            ReactionCursor::Linked(mut list) => {
                let Some(payload) = list.next(self.jobs, Some)? else {
                    return Ok(None);
                };
                let Some(job) = payload.ready() else {
                    return Err(invalid);
                };
                (job, list)
            }
        };
        let record = Dormant::from_job(job, self.owner).ok_or(invalid)?;
        self.cursor = ReactionCursor::Linked(list);
        Ok(Some(record))
    }
}

enum ReactionCursor {
    Start(Chain),
    Linked(List),
}

/// A decoded callback realm. A live chain must agree with the capture.
/// Revocation can erase its target before or after enqueueing, leaving
/// only the realm link already checked by the snapshot reader.
pub struct SavedRealm(JobContext);

impl SavedRealm {
    pub const fn new(context: JobContext) -> Self {
        Self(context)
    }

    /// Validate the old capture before changing which realm a forwarding
    /// reaction will run in. The modern target is still checked at attachment.
    pub fn forwarded(self, source: RealmId, callback: RealmId) -> Option<Self> {
        let context = self.resolve(Some(source))?;
        Some(Self(JobContext {
            realm: callback,
            ..context
        }))
    }

    fn resolve(self, expected: Option<RealmId>) -> Option<JobContext> {
        if expected.is_some_and(|realm| realm != self.0.realm) {
            return None;
        }
        Some(self.0)
    }
}

/// Provisional queue with capacity and queued-job reservations already held.
/// Only a successful, complete restore can turn this into a running queue.
pub struct Restore<'a, H: JobHost> {
    bound: bool,
    host: &'a H,
    budget: &'a mut Budget,
    jobs: &'a mut Jobs<H>,
    requests: usize,
}

impl<H: JobHost> Restore<'_, H> {
    /// Only one fresh heap may claim the reconstructed links.
    pub fn bind(
        &mut self,
        owner: &mut QueueOwner,
        payer: Option<jillclimb_policy::Account>,
    ) -> Result<(), Fault<H::Error>> {
        if let Some(account) = payer {
            account.check(self.budget)?;
        }
        if self.bound || owner.bound() {
            return Err(Fault::InvalidState);
        }
        owner.0 = self.jobs.indices();
        self.bound = true;
        Ok(())
    }

    /// Only an incomplete wire record from the same resolving round can
    /// acquire links. Valid live promises never have these states.
    pub fn relink<K>(
        &self,
        destination: PromiseEdit<'_, K>,
        linked: Promise,
        payer: Option<jillclimb_policy::Account>,
    ) -> Result<(), Fault<H::Error>> {
        let owner = destination.1.ok_or(Fault::InvalidState)?;
        owner.check(self.jobs)?;
        if !owner.bound() {
            payer.ok_or(Fault::InvalidState)?.check(self.budget)?;
        }
        let slot = destination.0;
        if !self.bound {
            return Err(Fault::InvalidState);
        }
        // Build the only admissible update from the live record. Arena
        // capacity alone grants no authority over the waiter or settlement.
        let mut next = *slot;
        let dormant = match &mut next.state {
            State::Pending {
                phase,
                handled,
                reactions,
                ..
            } => {
                let missing = *handled && reactions.ticket.is_none();
                match *phase {
                    Phase::Reserved => *phase = Phase::Open,
                    Phase::Unlinked(job) => {
                        if owner.bound()
                            && matches!(
                                linked.state,
                                State::Pending {
                                    phase: Phase::Queued(_),
                                    ..
                                }
                            )
                        {
                            *phase = Phase::Queued(job);
                        }
                    }
                    Phase::Open | Phase::Queued(_) if missing => {}
                    Phase::Open | Phase::Queued(_) | Phase::Claimed => {
                        return Err(Fault::InvalidState);
                    }
                }
                missing.then_some(reactions)
            }
            State::Waiting {
                handled: true,
                reactions,
                ..
            } if reactions.ticket.is_none() => Some(reactions),
            State::PreparingDisposal(_) | State::Waiting { .. } | State::Settled { .. } => {
                return Err(Fault::InvalidState);
            }
        };
        if owner.bound()
            && let Some(list) = dormant
        {
            let chain = linked.reactions();
            if chain.ticket.is_some() {
                chain.dormant_head(self.jobs.rows, self.jobs.slots.read()?, linked.id())?;
            }
            *list = chain;
        }
        if next != linked {
            return Err(Fault::InvalidState);
        }
        *slot = next;
        Ok(())
    }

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
        mut validate: impl FnMut(Value, RequestResult<'_>) -> Result<(), Fault<H::Error>>,
    ) -> Result<RestoredRequests, SnapshotError<H::Error, R::Error>>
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
            let result = RequestResult {
                callbacks,
                arena: self.jobs.arena.as_ref().ok_or(SnapshotError::Invalid)?,
            };
            validate(value, result).map_err(SnapshotError::link)?;
            self.jobs.link_request(
                self.host,
                self.budget,
                owner,
                &mut queue,
                Request {
                    completion,
                    callbacks,
                },
            )?;
        }
        input.end()?;
        self.requests = self
            .requests
            .checked_sub(count)
            .ok_or(SnapshotError::Invalid)?;
        Ok(RestoredRequests { owner, queue })
    }

    pub fn dormant_reaction<C>(
        &mut self,
        source: &mut Promise,
        reactions: Reactions,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Reaction {
            promise: source.id(),
            reactions,
            realm: RealmId::PRIMARY,
            source: None,
        };
        self.attach(source, job, false)
    }

    /// Select the callback from the same source and reactions we publish.
    pub fn reaction<C>(
        &mut self,
        source: &mut Promise,
        reactions: Reactions,
        saved: SavedRealm,
        lookup: impl FnOnce(RealmTarget) -> Result<Option<RealmId>, Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let promise = source.id();
        let result = source.result().ok_or(SnapshotError::Invalid)?;
        let target = reactions.selected(result).realm_target(promise);
        let context = saved
            .resolve(lookup(target)?)
            .ok_or(SnapshotError::Invalid)?;
        self.attach(
            source,
            Job::Reaction {
                promise,
                reactions,
                realm: context.realm,
                source: context.source,
            },
            true,
        )
    }

    pub fn import_reaction<C>(
        &mut self,
        promise: &mut Promise,
        evaluation: &mut Promise,
        namespace: ObjectId,
        ready: Option<JobContext>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        if ready.is_some_and(|ctx| ctx.realm != RealmId::PRIMARY) {
            return Err(SnapshotError::Invalid);
        }
        let reaction =
            ImportReaction::new(promise, evaluation, namespace).ok_or(SnapshotError::Invalid)?;
        let phase = promise
            .phase(Phase::Unlinked(Owner::ImportReaction))
            .ok_or(SnapshotError::Invalid)?;
        self.attach(
            evaluation,
            Job::ImportReaction {
                reaction,
                source: ready.and_then(|ctx| ctx.source),
            },
            ready.is_some(),
        )?;
        *phase = Phase::Queued(Owner::ImportReaction);
        Ok(())
    }

    fn attach<C>(
        &mut self,
        source: &mut Promise,
        job: Job,
        ready: bool,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        if !source.handled() || self.jobs.free.is_none() || source.result().is_some() != ready {
            return Err(SnapshotError::Invalid);
        }
        let (list, _) = source.state.reactions().ok_or(SnapshotError::Invalid)?;
        self.jobs
            .link(self.host, self.budget, Insertion::Job(job, list))?;
        Ok(())
    }

    pub fn thenable<C>(
        &mut self,
        source: &mut Promise,
        thenable: ObjectId,
        function: ObjectId,
        saved: SavedRealm,
        lookup: impl FnOnce(RealmTarget) -> Result<Option<RealmId>, Fault<H::Error>>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let target = RealmTarget::Handler {
            source: source.id(),
            function,
        };
        let context = saved
            .resolve(lookup(target)?)
            .ok_or(SnapshotError::Invalid)?;
        let then = Callback {
            function,
            realm: context.realm,
        };
        if source.id() == thenable {
            return Err(SnapshotError::Invalid);
        }
        let job = Job::Thenable {
            resolver: source.pair(),
            thenable,
            then,
            source: context.source,
        };
        self.queued(source, Owner::Thenable, job)
    }

    pub fn import<C>(
        &mut self,
        source: &mut Promise,
        referrer: u32,
        name: ModuleName,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Import(Import {
            promise: source.id(),
            referrer,
            name,
        });
        self.queued(source, Owner::Import, job)
    }

    pub fn imported<C>(
        &mut self,
        source: &mut Promise,
        result: Result<ObjectId, Value>,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let job = Job::Imported {
            promise: source.id(),
            result,
        };
        self.queued(source, Owner::Imported, job)
    }

    fn queued<C>(
        &mut self,
        source: &mut Promise,
        owner: Owner,
        job: Job,
    ) -> Result<(), SnapshotError<H::Error, C>> {
        let phase = source
            .phase(Phase::Unlinked(owner))
            .ok_or(SnapshotError::Invalid)?;
        if self.jobs.free.is_none() {
            return Err(SnapshotError::Invalid);
        }
        self.jobs
            .link(self.host, self.budget, Insertion::Job(job, None))?;
        *phase = Phase::Queued(owner);
        Ok(())
    }
}

/// Authority to reserve the result of one decoded request. The borrow
/// ends before the next request is read or the arena can be published.
pub struct RequestResult<'a> {
    callbacks: Callbacks,
    arena: &'a RequestIndices,
}

impl RequestResult<'_> {
    pub const fn callbacks(&self) -> Callbacks {
        self.callbacks
    }

    pub fn into_callbacks(self, owner: &QueueOwner) -> Option<Callbacks> {
        (Some(*self.arena) == owner.0).then_some(self.callbacks)
    }
}

/// One decoded queue and the generator identified on each request.
pub struct RestoredRequests {
    owner: ObjectId,
    queue: Requests,
}
impl RestoredRequests {
    pub const fn owner(&self) -> ObjectId {
        self.owner
    }
    /// Only the heap that claimed this arena can publish its generator links.
    pub fn into_owned<K>(self, key: K, owner: &QueueOwner) -> Option<Requests<Stored<K>>>
    where
        K: StoredRequestKey,
    {
        let (indices, list) = self.queue.0?;
        let initial = owner.0;
        (Some(indices) == initial).then_some(Requests(Some((indices, list)), Stored(key)))
    }

    pub const fn into_queue(self) -> Requests {
        self.queue
    }
}

/// The heap keeps this non-copyable half of its queue identity. Neither
/// slot numbers nor matching lists distinguish a snapshot from its source.
#[derive(Default)]
pub struct QueueOwner(Option<RequestIndices>);

impl QueueOwner {
    /// Both sides of a heap and queue association must finish the
    /// same moving collection before any callback can be selected.
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if let Some(indices) = &mut self.0 {
            *indices = gc.request_links(*indices)?;
        }
        Ok(())
    }

    pub const EMPTY: Self = Self(None);

    pub const fn bound(&self) -> bool {
        self.0.is_some()
    }

    pub fn check_storage<H>(&self, jobs: &Jobs<H>, budget: &Budget) -> Result<(), Fault<H::Error>>
    where
        H: JobHost,
    {
        self.check(jobs)?;
        jobs.slots.check_payer(budget)
    }

    pub fn check<H>(&self, jobs: &Jobs<H>) -> Result<(), Fault<H::Error>>
    where
        H: JobHost,
    {
        if self.0 != jobs.indices() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// The first successful generator request already has a fresh identity.
    pub fn push<H>(
        &mut self,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        requests: &mut Requests<Stored<H::RequestOwner>>,
        request: Request,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost,
    {
        self.check(jobs)?;
        jobs.push_request(host, budget, owner, requests, request)?;
        self.0 = jobs.indices();
        Ok(())
    }

    /// Do not bind a heap after a refused first insertion.
    fn enqueue<H>(
        owner: Option<&mut Self>,
        jobs: &mut Jobs<H>,
        insert: impl FnOnce(&mut Jobs<H>) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: JobHost,
    {
        let Some(owner) = owner else {
            return insert(jobs);
        };
        owner.check(jobs)?;
        let arena = jobs.request_arena()?;
        insert(jobs)?;
        jobs.arena = Some(arena);
        owner.0 = jobs.indices();
        Ok(())
    }

    /// A live import acquires a new Promise with no escaped resolver.
    pub fn import<H>(
        &mut self,
        key: &H::RequestOwner,
        jobs: &mut Jobs<H>,
        host: &H,
        budget: &mut Budget,
        request: Import,
    ) -> Result<Promise, Fault<H::Error>>
    where
        H: JobHost,
    {
        let (mut result, _) = Promise::new(request.promise);
        result.edit_with(key, self).enqueue_import(
            jobs,
            host,
            budget,
            request.referrer,
            request.name,
        )?;
        Ok(result)
    }
}

/// This identity is never serialized or transferred to the next FIFO head.
#[derive(Clone, Copy, Eq, PartialEq)]
struct HeadId(climb_identity::Identity);

impl core::fmt::Debug for HeadId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HeadId")
    }
}

/// Standalone links have a single owner even after a slot is recycled.
#[derive(Debug, Eq, PartialEq)]
pub struct Standalone;

/// A live queue is copyable only with the host's private ownership key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stored<K>(K);

/// The generator's pending requests. Only an executing or draining
/// generator has a queue. Its links are private to the job arena.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Requests<K = Standalone>(Option<(RequestIndices, List)>, K);

impl Requests {
    pub const EMPTY: Self = Self(None, Standalone);
}

impl<K> Requests<Stored<K>>
where
    K: StoredRequestKey,
{
    pub const fn owned(key: K) -> Self {
        Self(None, Stored(key))
    }
}

impl<K> Requests<K> {
    pub fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if let Some((indices, mut list)) = self.0 {
            let indices = gc.request_links(indices)?;
            list.gc(gc)?;
            self.0 = Some((indices, list));
        }
        Ok(())
    }

    fn list<H>(&self, jobs: &Jobs<H>) -> Result<List, Fault<H::Error>>
    where
        H: JobHost,
    {
        match self.0 {
            None => Ok(List::EMPTY),
            Some((indices, links)) if Some(indices) == jobs.indices() => Ok(links),
            Some(_) => Err(Fault::InvalidState),
        }
    }

    pub const fn count(&self) -> u32 {
        match self.0 {
            Some((_, links)) => links.count,
            None => 0,
        }
    }

    pub fn write_snapshot<H, W>(
        &self,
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
        jobs.slots.check_payer(out.budget())?;
        let mut list = self.list(jobs)?;
        out.check()?;
        // The first row establishes the generator before any queue output.
        let mut next = || list.next(jobs, |v| v.request(owner));
        let mut current = next()?;
        out.begin("queue")?;
        out.named_u32("request_count", self.count())?;
        while let Some(request) = current {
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
            current = next()?;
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
pub struct JobSlot {
    row: Option<Row>,
    payload: Payload,
}

impl Default for JobSlot {
    fn default() -> Self {
        Self {
            row: None,
            payload: Payload::free(None),
        }
    }
}

/// Independent issuers may allocate the same numbers. Carry the issuer
/// even on free rows so substituting an opaque slot cannot redirect a write.
#[derive(Clone, Copy)]
struct Row {
    issuer: &'static RequestArenas,
    number: NonZeroU64,
}

impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.issuer, other.issuer) && self.number == other.number
    }
}

/// Each admitted buffer owns consecutive rows of one issuer.
/// Restore and growth issue fresh numbers. Nothing is serialized.
#[derive(Clone, Copy)]
struct Rows {
    top: u64,
    issuer: Option<&'static RequestArenas>,
}

impl Rows {
    const EMPTY: Self = Self {
        top: 0,
        issuer: None,
    };

    fn issue<E>(count: usize, issuer: &'static RequestArenas) -> Result<Self, Fault<E>> {
        let count = u64::try_from(count).map_err(|_| Fault::Overflow)?;
        issuer
            .rows
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(count))
            .map(|top| Self {
                top,
                issuer: Some(issuer),
            })
            .map_err(|_| Fault::Overflow)
    }

    fn row<E>(self, pos: usize) -> Result<Row, Fault<E>> {
        let issuer = self.issuer.ok_or(Fault::InvalidState)?;
        let offset = u64::try_from(pos).map_err(|_| Fault::Overflow)?;
        let number = self
            .top
            .checked_sub(offset)
            .and_then(NonZeroU64::new)
            .ok_or(Fault::InvalidState)?;
        Ok(Row { issuer, number })
    }

    fn registration<E>(self) -> Result<Registration, Fault<E>> {
        let issuer = self.issuer.ok_or(Fault::InvalidState)?;
        Registration::issue(&issuer.registrations).ok_or(Fault::Overflow)
    }

    fn empty<E>(self, pos: usize, next: Option<SlotId>) -> Result<JobSlot, Fault<E>> {
        Ok(JobSlot {
            row: Some(self.row(pos)?),
            payload: Payload::free(next),
        })
    }

    fn check<E>(self, slot: &JobSlot, pos: usize) -> Result<(), Fault<E>> {
        if slot.row != Some(self.row(pos)?) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn read<E>(self, slots: &[JobSlot], pos: usize) -> Result<&JobSlot, Fault<E>> {
        let slot = slots.get(pos).ok_or(Fault::Capacity)?;
        self.check(slot, pos)?;
        Ok(slot)
    }

    fn write<E>(self, slots: &mut [JobSlot], pos: usize) -> Result<&mut JobSlot, Fault<E>> {
        let slot = slots.get_mut(pos).ok_or(Fault::Capacity)?;
        self.check(slot, pos)?;
        Ok(slot)
    }
}

/// Complement an index to reserve zero for absent links.
#[derive(Clone, Copy)]
struct SlotId(NonZeroU32);

impl SlotId {
    fn new<E>(index: u32) -> Result<Self, Fault<E>> {
        NonZeroU32::new(!index).map(Self).ok_or(Fault::Overflow)
    }

    const fn index(self) -> u32 {
        !self.0.get()
    }
}

// Insertion cannot carry an existing link or queue a request on the ready FIFO.
enum Insertion<'a> {
    Job(Job, Option<&'a mut Chain>),
    Request(ObjectId, Request, &'a mut List),
}

// Through v34 each slot paid for an optional payload and a separate
// next index. v33 added the source to the existing realm capture.
type PreviousSlot<C> = (Option<PreviousPayload<C>>, Option<u32>);

#[expect(dead_code, reason = "layout of the saved job allocation")]
enum PreviousPayload<C> {
    Job((PreviousJob, C)),
    Request(ObjectId, Request),
}

#[expect(dead_code, reason = "layout before jobs carried their own context")]
enum PreviousJob {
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

// Pack copyable values and handler coordinates. Presence lives in the variant
// so every ObjectId remains available. A slot can then hold its full issuer
// and serial without changing the charged size or any saved representation.
#[derive(Clone, Copy)]
#[repr(C, packed)]
struct Packed<T: Copy>(T);

#[derive(Clone, Copy)]
enum Handlers {
    Both(Packed<(ObjectId, ObjectId, Callbacks)>),
    Fulfilled(Packed<(ObjectId, Callbacks)>),
    Rejected(Packed<(ObjectId, Callbacks)>),
    Neither(Packed<Callbacks>),
    Dispose(Packed<Disposal>),
    Await(Packed<(ObjectId, ObjectId)>),
}

impl Handlers {
    const fn new(reactions: Reactions) -> Self {
        match reactions {
            Reactions::Await {
                fulfilled,
                rejected,
            } => Self::Await(Packed((fulfilled, rejected))),
            Reactions::Dispose(v) => Self::Dispose(Packed(v)),
            Reactions::Then {
                fulfilled,
                rejected,
                capability,
            } => match (fulfilled, rejected) {
                (Some(a), Some(b)) => Self::Both(Packed((a, b, capability))),
                (Some(a), None) => Self::Fulfilled(Packed((a, capability))),
                (None, Some(b)) => Self::Rejected(Packed((b, capability))),
                (None, None) => Self::Neither(Packed(capability)),
            },
        }
    }

    const fn read(self) -> Reactions {
        let (fulfilled, rejected, capability) = match self {
            Self::Await(Packed((fulfilled, rejected))) => {
                return Reactions::Await {
                    fulfilled,
                    rejected,
                };
            }
            Self::Dispose(Packed(v)) => return Reactions::Dispose(v),
            Self::Both(Packed((a, b, c))) => (Some(a), Some(b), c),
            Self::Fulfilled(Packed((a, c))) => (Some(a), None, c),
            Self::Rejected(Packed((b, c))) => (None, Some(b), c),
            Self::Neither(Packed(c)) => (None, None, c),
        };
        Reactions::Then {
            fulfilled,
            rejected,
            capability,
        }
    }
}

#[derive(Clone, Copy)]
struct Payload {
    work: Work,
    next: Option<SlotId>,
}

#[derive(Clone, Copy)]
enum Work {
    Free,
    Request(ObjectId, RequestKind, Callbacks, Packed<Value>),
    Thenable(Resolver, ObjectId, Callback, Option<ScriptOrModule>),
    Imported(ObjectId, Packed<Result<ObjectId, Value>>),
    Import(Import),
    ImportReaction(ImportReaction, Option<ScriptOrModule>),
    Reaction(ObjectId, Handlers, RealmId, Option<ScriptOrModule>),
    Dormant(ObjectId, Handlers, u32, CompactStamp, u32),
    DormantImport(ImportReaction, u32, CompactStamp, u32),
}

impl Payload {
    const fn free(next: Option<SlotId>) -> Self {
        Self {
            work: Work::Free,
            next,
        }
    }

    const fn job(job: Job, next: Option<SlotId>) -> Self {
        let work = match job {
            Job::Thenable {
                resolver,
                thenable,
                then,
                source,
            } => Work::Thenable(resolver, thenable, then, source),
            Job::Imported { promise, result } => Work::Imported(promise, Packed(result)),
            Job::Import(import) => Work::Import(import),
            Job::ImportReaction { reaction, source } => Work::ImportReaction(reaction, source),
            Job::Reaction {
                promise,
                reactions,
                realm,
                source,
            } => Work::Reaction(promise, Handlers::new(reactions), realm, source),
        };
        Self { work, next }
    }

    const fn ready(self) -> Option<Job> {
        Some(match self.work {
            Work::Thenable(resolver, thenable, then, source) => Job::Thenable {
                resolver,
                thenable,
                then,
                source,
            },
            Work::Imported(promise, Packed(result)) => Job::Imported { promise, result },
            Work::Import(import) => Job::Import(import),
            Work::ImportReaction(reaction, source) => Job::ImportReaction { reaction, source },
            Work::Reaction(promise, reactions, realm, source) => Job::Reaction {
                promise,
                reactions: reactions.read(),
                realm,
                source,
            },
            Work::Free | Work::Request(..) | Work::Dormant(..) | Work::DormantImport(..) => {
                return None;
            }
        })
    }

    const fn dormant(
        record: Dormant,
        count: u32,
        ticket: CompactStamp,
        last: u32,
        next: Option<SlotId>,
    ) -> Self {
        let work = match record {
            Dormant::Reaction { promise, reactions } => {
                Work::Dormant(promise, Handlers::new(reactions), count, ticket, last)
            }
            Dormant::ImportReaction(reaction) => Work::DormantImport(reaction, count, ticket, last),
        };
        Self { work, next }
    }

    const fn head(self) -> Option<(Dormant, u32, CompactStamp, u32)> {
        match self.work {
            Work::Dormant(promise, reactions, count, ticket, last) => Some((
                Dormant::Reaction {
                    promise,
                    reactions: reactions.read(),
                },
                count,
                ticket,
                last,
            )),
            Work::DormantImport(reaction, count, ticket, last) => {
                Some((Dormant::ImportReaction(reaction), count, ticket, last))
            }
            Work::Free
            | Work::Request(..)
            | Work::Thenable(..)
            | Work::Imported(..)
            | Work::Import(..)
            | Work::ImportReaction(..)
            | Work::Reaction(..) => None,
        }
    }

    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if let Some(id) = self.occupied_link()? {
            *id = SlotId::new(gc.index(Space::Job, id.index())?)?;
        }
        if let Work::Request(owner, _, callbacks, value) = &mut self.work {
            *owner = gc.object(*owner)?;
            callbacks.gc(gc)?;
            value.0 = gc.value(value.0)?;
        } else if let Some((record, count, ticket, last)) = self.head() {
            let last = gc.index(Space::Job, last)?;
            let mut job = record.job(RealmId::PRIMARY);
            job.gc(gc)?;
            let record =
                Dormant::from_job(job, job.reaction_source()?).ok_or(Fault::InvalidState)?;
            *self = Self::dormant(record, count, ticket, last, self.next);
        } else {
            let mut job = self.ready().ok_or(Fault::InvalidState)?;
            job.gc(gc)?;
            *self = Self::job(job, self.next);
        }
        Ok(())
    }

    const fn occupied_link<E>(&mut self) -> Result<&mut Option<SlotId>, Fault<E>> {
        if matches!(self.work, Work::Free) {
            return Err(Fault::InvalidState);
        }
        Ok(&mut self.next)
    }

    const fn queued(owner: ObjectId, request: Request) -> Self {
        let (method, value) = match request.completion {
            Resumption::Next(v) => (RequestKind::Next, v),
            Resumption::Return(v) => (RequestKind::Return, v),
            Resumption::Throw(v) => (RequestKind::Throw, v),
        };
        Self {
            work: Work::Request(owner, method, request.callbacks, Packed(value)),
            next: None,
        }
    }

    fn request(self, owner: ObjectId) -> Option<Request> {
        let Work::Request(generator, method, callbacks, Packed(value)) = self.work else {
            return None;
        };
        if generator != owner {
            return None;
        }
        let completion = match method {
            RequestKind::Next => Resumption::Next(value),
            RequestKind::Return => Resumption::Return(value),
            RequestKind::Throw => Resumption::Throw(value),
        };
        Some(Request {
            completion,
            callbacks,
        })
    }
}

#[derive(Clone, Copy)]
enum RequestKind {
    Next,
    Return,
    Throw,
}

/// The queue stores the ordinal beside its list. Copies carried across
/// queues need the full identity, including the permanent issuer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C, packed(2))]
struct Chain {
    first: u32,
    ticket: Option<Registration>,
}

impl Chain {
    const EMPTY: Self = Self {
        first: 0,
        ticket: None,
    };

    fn gc(&mut self, gc: &mut Gc<'_>) -> jillclimb_gc::Result {
        if self.ticket.is_some() {
            self.first = gc.index(Space::Job, self.first)?;
        }
        Ok(())
    }

    fn registered_head(self, rows: Rows, payload: Payload, owner: ObjectId) -> Option<(List, Job)> {
        let (record, count, ticket, last) = payload.head()?;
        let job = record.job(RealmId::PRIMARY);
        if Dormant::from_job(job, owner).is_none()
            || !self.ticket?.matches(&rows.issuer?.registrations, ticket)
        {
            return None;
        }
        Some((
            List {
                first: self.first,
                count,
                last,
            },
            job,
        ))
    }

    fn dormant_head<E>(
        self,
        rows: Rows,
        slots: &[JobSlot],
        owner: ObjectId,
    ) -> Result<(List, Job), Fault<E>> {
        self.registered_head(rows, rows.read(slots, index(self.first)?)?.payload, owner)
            .ok_or(Fault::InvalidState)
    }

    fn register<E>(
        &mut self,
        rows: Rows,
        slots: &mut [JobSlot],
        head: u32,
        job: Job,
    ) -> Result<(), Fault<E>> {
        let owner = job.reaction_source()?;
        let pos = index(head)?;
        if self.ticket.is_none() {
            let record = Dormant::from_job(job, owner).ok_or(Fault::InvalidState)?;
            let ticket = rows.registration()?;
            rows.write(slots, pos)?.payload =
                Payload::dormant(record, 1, ticket.stamp(), head, None);
            *self = Self {
                first: head,
                ticket: Some(ticket),
            };
            return Ok(());
        }
        let (mut list, _) = self.dormant_head(rows, slots, owner)?;
        let ticket = rows.registration()?;
        list.append(
            rows,
            slots,
            List {
                first: head,
                last: head,
                count: 1,
            },
        )?;
        // Both rows were checked on this exclusive slice.
        let (Work::Dormant(_, _, count, current, last)
        | Work::DormantImport(_, count, current, last)) =
            &mut rows.write(slots, index(self.first)?)?.payload.work
        else {
            return Err(Fault::InvalidState);
        };
        *current = ticket.stamp();
        *count = list.count;
        *last = head;
        rows.write(slots, pos)?.payload = Payload::job(job, None);
        self.ticket = Some(ticket);
        Ok(())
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
            *self = Self {
                first: gc.index(Space::Job, self.first)?,
                last: gc.index(Space::Job, self.last)?,
                count: self.count,
            };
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
        let value = decode(slot.payload).ok_or(Fault::InvalidState)?;
        *self = self.rest(slot.payload.next).ok_or(Fault::InvalidState)?;
        Ok(Some(value))
    }

    fn append<E>(
        &mut self,
        rows: Rows,
        slots: &mut [JobSlot],
        other: Self,
    ) -> Result<(), Fault<E>> {
        if self.count == 0 {
            *self = other;
            return Ok(());
        }
        let count = self.count.checked_add(other.count).ok_or(Fault::Overflow)?;
        let last = rows.write(slots, index(self.last)?)?;
        let next = last.payload.occupied_link()?;
        if self.last == other.last || next.is_some() {
            return Err(Fault::InvalidState);
        }
        *next = Some(SlotId::new(other.first)?);
        self.last = other.last;
        self.count = count;
        Ok(())
    }

    fn selection<'a, E>(
        &mut self,
        rows: Rows,
        slots: &'a mut [JobSlot],
        owner: ObjectId,
        result: Settlement,
        first_realm: &'a mut RealmId,
    ) -> Result<(Selection<'a>, RealmTarget), Fault<E>> {
        let slot = rows.write(slots, index(self.first)?)?;
        let next = slot.payload.next;
        let (source, target, selection) = match &mut slot.payload.work {
            Work::Dormant(promise, r, ..) => (
                *promise,
                r.read().selected(result).realm_target(*promise),
                Selection::Callback(first_realm),
            ),
            Work::Reaction(promise, r, realm, ..) => (
                *promise,
                r.read().selected(result).realm_target(*promise),
                Selection::Callback(realm),
            ),
            Work::DormantImport(r, ..) | Work::ImportReaction(r, ..) => {
                (r.evaluation, RealmTarget::Direct(owner), Selection::Import)
            }
            Work::Free
            | Work::Request(..)
            | Work::Thenable(..)
            | Work::Import(..)
            | Work::Imported(..) => return Err(Fault::InvalidState),
        };
        if source != owner {
            return Err(Fault::InvalidState);
        }
        *self = self.rest(next).ok_or(Fault::InvalidState)?;

        Ok((selection, target))
    }

    fn rest(self, next: Option<SlotId>) -> Option<Self> {
        let count = self.count.checked_sub(1)?;
        if count == 0 {
            return (self.first == self.last && next.is_none()).then_some(Self::EMPTY);
        }
        Some(Self {
            first: next?.index(),
            last: self.last,
            count,
        })
    }
}

fn initialize_free<H>(
    host: &H,
    budget: &mut Budget,
    rows: Rows,
    slots: &mut [JobSlot],
    old: usize,
) -> Result<Option<SlotId>, Fault<H::Error>>
where
    H: Host,
{
    let mut free = None;
    for (index, slot) in slots.iter_mut().enumerate().skip(old).rev() {
        budget.check(host)?;
        let position = SlotId::new(u32::try_from(index).map_err(|_| Fault::Overflow)?)?;
        *slot = rows.empty(index, free)?;
        free = Some(position);
    }
    Ok(free)
}

fn index<E>(slot: u32) -> Result<usize, Fault<E>> {
    usize::try_from(slot).map_err(|_| Fault::Overflow)
}
