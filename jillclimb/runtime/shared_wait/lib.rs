//! Waiter lists for one host-granted agent cluster. Slot storage is
//! borrowed exclusively and block identities are never recycled.
#![no_std]

use core::convert::Infallible;
use core::future::poll_fn;
use core::num::{NonZeroU32, NonZeroU64};
use core::ops::Range;
use core::pin::pin;
use core::ptr;
use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{Relaxed, SeqCst},
};
use core::task::Poll;

use jillclimb_policy::{Account, Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_shared_lane::Lane;

/// One cluster's fixed, exclusively initialized wait storage. Each grant
/// charges the full extent. The host chooses capacity before sharing.
pub struct WaitQueue<'a> {
    slots: &'a [WaitSlot],
    locked: AtomicBool,
    blocks: AtomicU64,
    batches: AtomicU64,
}

impl<'a> WaitQueue<'a> {
    pub fn new(slots: &'a mut [WaitSlot]) -> Self {
        for (index, slot) in slots.iter_mut().enumerate() {
            *slot = WaitSlot::default();
            *slot.order.get_mut() = index;
        }
        Self {
            slots,
            locked: AtomicBool::new(false),
            blocks: AtomicU64::new(0),
            batches: AtomicU64::new(0),
        }
    }

    pub const fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn bytes(capacity: usize) -> Option<usize> {
        // A single notify reports a u32 count across the whole cluster.
        u32::try_from(capacity).ok()?;
        size_of::<Self>().checked_add(size_of::<WaitSlot>().checked_mul(capacity)?)
    }
}

/// Slot identities are stable so a suspended agent can borrow its signal.
/// The order fields form a separate permutation in registration order.
/// Freeing a slot only clears its owner. Only the monitor may reuse one.
#[derive(Default)]
pub struct WaitSlot {
    order: AtomicUsize,
    owner: AtomicU64,
    block: AtomicU64,
    offset: AtomicUsize,
    local: AtomicBool,
    token: AtomicU32,
    batch: AtomicU64,
}

/// A block receives a permanent identity in this cluster before the
/// host distributes references. Reusing a backing allocation cannot
/// cause an old registration to match the new block.
pub struct WaitBlock<'a> {
    queue: &'a WaitQueue<'a>,
    words: &'a [AtomicU64],
    id: NonZeroU64,
}

impl<'a> WaitBlock<'a> {
    pub fn new(queue: &'a WaitQueue<'a>, words: &'a [AtomicU64]) -> Option<Self> {
        let previous = queue
            .blocks
            .fetch_update(SeqCst, SeqCst, |n| n.checked_add(1))
            .ok()?;
        let id = NonZeroU64::new(previous.checked_add(1)?)?;
        Some(Self { queue, words, id })
    }

    pub const fn words(&self) -> &'a [AtomicU64] {
        self.words
    }

    pub const fn queue(&self) -> &'a WaitQueue<'a> {
        self.queue
    }

    /// The caller checks the current grant and live length. Check
    /// alignment, waitable width and physical extent together here.
    pub fn at(&self, range: Range<usize>) -> Option<Place<'a>> {
        let size = range.len();
        let offset = range.start;
        if !matches!(size, 4 | 8) || !offset.is_multiple_of(size) {
            return None;
        }
        let lane = Lane::at(self.words, range)?;
        Some(Place {
            queue: self.queue,
            block: self.id,
            offset,
            lane,
        })
    }
}

#[derive(Clone, Copy)]
pub struct Place<'a> {
    queue: &'a WaitQueue<'a>,
    block: NonZeroU64,
    offset: usize,
    lane: Lane<'a>,
}

/// Process-local identity of a single agent. Block grants are checked separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enrollment(NonZeroU64);

impl Enrollment {
    fn issue() -> Option<Self> {
        // A suspended notification can outlive its queue. Reusing even
        // the same slot storage must not recycle this identity.
        static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
        let serial = NEXT
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()?;
        Some(Self(NonZeroU64::new(serial)?))
    }
}

/// Authority to edit an agent's Promise registrations. Observing the
/// public enrollment never grants the ability to consume its tokens.
#[derive(Clone, Copy)]
pub struct RegistrationOwner(Enrollment);

/// A unique live instance. Only this agent can recover its own tokens.
/// No token or agent identifier is exported in a snapshot.
pub struct Agent<'a> {
    payer: Account,
    queue: &'a WaitQueue<'a>,
    owner: Enrollment,
    last: AtomicU32,
    state: AtomicU8,
}

impl<'a> Agent<'a> {
    const LIVE: u8 = 0;
    const RETIRED: u8 = 1;
    /// A completed retirement skips the destruction scan unless it saw
    /// a synchronous lease. Only the lease may release its slot early.
    const DRAINED: u8 = 2;

    pub fn join(
        cancel: &impl Cancellation,
        budget: &mut Budget,
        queue: &'a WaitQueue<'a>,
    ) -> Result<Self, Fault<Infallible>> {
        WaitQueue::bytes(queue.capacity()).ok_or(Fault::Overflow)?;
        // Prepay cleanup. Destruction must work after cancellation or
        // exhaustion, and may never wait for the monitor.
        budget
            .spend(cancel, Resource::Fuel, queue.slots.len())
            .map_err(Stop::fault)?;
        budget
            .spend(cancel, Resource::Fuel, 1)
            .map_err(Stop::fault)?;
        Ok(Self {
            queue,
            payer: budget.account().ok_or(Fault::Overflow)?,
            owner: Enrollment::issue().ok_or(Fault::Overflow)?,
            last: AtomicU32::new(0),
            state: AtomicU8::new(Self::LIVE),
        })
    }

    /// A heap using this agent must belong to the instance that paid
    /// for cleanup, even before either has registered its first waiter.
    pub const fn payer(&self) -> Account {
        self.payer
    }

    pub const fn enrollment(&self) -> Enrollment {
        self.owner
    }

    pub fn belongs_to(&self, queue: &WaitQueue<'_>) -> bool {
        ptr::eq(self.queue, queue)
    }

    pub const fn capacity(&self) -> usize {
        self.queue.slots.len()
    }

    /// An asynchronous token belongs to the heap that first registered
    /// with this agent. The last token is nonzero even after delivery.
    pub fn for_heap(
        &self,
        previous: Option<RegistrationOwner>,
    ) -> Result<Participant<'_>, Fault<Infallible>> {
        if previous.is_some_and(|owner| owner.0 != self.owner) {
            return Err(Fault::InvalidState);
        }
        let participant = Participant {
            agent: self,
            first: previous.is_none(),
        };
        participant.check()?;
        Ok(participant)
    }

    /// A pending registration prevents a snapshot from duplicating a waiter.
    pub fn occupied(&self) -> bool {
        self.queue.slots.iter().any(|slot| self.owns(slot))
    }

    /// Commit only after the caller has prepared the entire result and
    /// job reservation. A refusal leaves the queue unchanged.
    pub async fn register<'w>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<Place<'w>, Fault<Infallible>>,
        expected: u64,
        token: NonZeroU32,
        owner: &mut Option<RegistrationOwner>,
    ) -> Result<Admission<()>, Fault<Infallible>> {
        let participant = self.for_heap(*owner)?;
        pin!(Monitor::run(self, cancel, budget, fresh, |lock, place| {
            // Issue only under the monitor when the value still matches.
            participant.check()?;
            let admission = lock.at(place)?.register(expected, token)?;
            if let Admission::Granted(()) = admission {
                *owner = Some(RegistrationOwner(self.owner));
            }
            Ok(admission)
        }))
        .await
    }

    /// A synchronous registration has no promise. Its lease unregisters
    /// even if the executor drops an unpolled suspension request.
    pub async fn sleep<'w>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<Place<'w>, Fault<Infallible>>,
        expected: u64,
    ) -> Result<Admission<Sleep<'_>>, Fault<Infallible>> {
        pin!(Monitor::run(self, cancel, budget, fresh, |lock, place| {
            lock.at(place)?.sleep(expected)
        }))
        .await
    }

    /// Same-agent delivery is immediate. Remote delivery
    /// follows notify order, then registration order within that batch.
    pub async fn next(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        delivery: Delivery,
    ) -> Result<Option<NonZeroU32>, Fault<Infallible>> {
        if let Delivery::Selected(batch) = delivery
            && batch.owner != self.enrollment()
        {
            return Err(Fault::InvalidState);
        }
        pin!(Monitor::run(
            self,
            cancel,
            budget,
            || Ok(()),
            |lock, ()| lock.next(delivery)
        ))
        .await
    }

    /// Ignore timers already selected for delivery. A concurrent notify
    /// can still race this observation. Removal checks the result again.
    pub async fn selected(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        token: NonZeroU32,
    ) -> Result<bool, Fault<Infallible>> {
        self.payer.check(budget)?;
        budget
            .fuel(cancel, self.capacity())
            .await
            .map_err(Stop::fault)?;
        Ok(self
            .find(token)
            .is_some_and(|slot| slot.batch.load(SeqCst) != 0))
    }

    /// An async timeout that loses the race leaves the selected record
    /// for the notification job. Neither path can deliver it twice.
    pub async fn remove<'w>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<Place<'w>, Fault<Infallible>>,
        token: NonZeroU32,
        reason: Reason,
        owner: RegistrationOwner,
    ) -> Result<bool, Fault<Infallible>> {
        if self.owner != owner.0 {
            return Err(Fault::InvalidState);
        }
        pin!(Monitor::run(self, cancel, budget, fresh, |lock, place| {
            lock.at(place)?.remove(token, reason)
        }))
        .await
    }

    fn retired(&self) -> bool {
        self.state.load(SeqCst) != Self::LIVE
    }

    fn owns(&self, slot: &WaitSlot) -> bool {
        slot.owner.load(SeqCst) == self.owner.0.get()
    }

    fn find(&self, token: NonZeroU32) -> Option<&WaitSlot> {
        self.queue
            .slots
            .iter()
            .find(|slot| self.owns(slot) && slot.token.load(SeqCst) == token.get())
    }

    /// Retire pending async waits once. Synchronous leases own their
    /// slots until drop. Issued owner IDs are never reused.
    pub fn retire(&self) {
        if self
            .state
            .compare_exchange(Self::LIVE, Self::RETIRED, SeqCst, SeqCst)
            .is_err()
        {
            return;
        }
        let mut drained = true;
        for slot in self.queue.slots {
            if !self.owns(slot) {
                continue;
            }
            if slot.token.load(SeqCst) == 0 {
                drained = false;
                continue;
            }
            // If cleanup races removal, never clear a replacement slot.
            let _previous = slot
                .owner
                .compare_exchange(self.owner.0.get(), 0, SeqCst, SeqCst);
        }
        // An append racing past this scan observes retirement after
        // publishing its owner and clears the slot under the monitor.
        if drained {
            self.state.store(Self::DRAINED, SeqCst);
        }
    }
}

impl Drop for Agent<'_> {
    fn drop(&mut self) {
        if *self.state.get_mut() == Self::DRAINED {
            return;
        }
        // Exclusive access rules out a live Sleep, its borrowed signal
        // and concurrent removal. This also reclaims forgotten leases.
        for slot in self.queue.slots {
            if self.owns(slot) {
                slot.owner.store(0, SeqCst);
            }
        }
    }
}

/// Registration and local selection share one enrollment. A first
/// participant can be held across another heap's registration.
pub struct Participant<'a> {
    agent: &'a Agent<'a>,
    first: bool,
}

impl<'a> Participant<'a> {
    pub const fn agent(&self) -> &'a Agent<'a> {
        self.agent
    }

    fn check(&self) -> Result<(), Fault<Infallible>> {
        if self.first && self.agent.last.load(SeqCst) != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    /// Select the entire FIFO prefix before another agent can register,
    /// expire a timer, or consume a notification. The caller signals
    /// the host only after this operation releases the monitor.
    pub async fn notify<'w>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<Place<'w>, Fault<Infallible>>,
        limit: u32,
    ) -> Result<Batch, Fault<Infallible>> {
        pin!(Monitor::run(
            self.agent,
            cancel,
            budget,
            fresh,
            |lock, place| {
                self.check()?;
                lock.at(place)?.notify(limit)
            }
        ))
        .await
    }
}

/// Only a granted registration consumes a token or changes the FIFO.
/// Other agents can exhaust shared capacity without faulting this agent.
#[derive(Debug, Eq, PartialEq)]
pub enum Admission<T> {
    Granted(T),
    NotEqual,
    Full,
}

#[derive(Clone, Copy, Debug)]
pub struct Batch {
    owner: Enrollment,
    pub count: u32,
    local: u32,
    id: u64,
}

impl Batch {
    pub const fn local(self) -> u32 {
        self.local
    }

    pub fn deliveries(self) -> Option<LocalBatch> {
        Some(LocalBatch {
            owner: self.owner,
            id: self.id,
            remaining: NonZeroU32::new(self.local)?,
        })
    }
}

/// Only the selecting agent can interpret a queue-local notification number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalBatch {
    owner: Enrollment,
    id: u64,
    remaining: NonZeroU32,
}

impl LocalBatch {
    pub fn after_one(self) -> Option<Self> {
        Some(Self {
            remaining: NonZeroU32::new(self.remaining.get() - 1)?,
            ..self
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Local,
    Selected(LocalBatch),
    Remote,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Notify,
    Timeout,
}

/// A durable signal. The host must subscribe its task before checking
/// this flag and the supplied deadline. An isolated block has no notifier.
#[derive(Clone, Copy, Default)]
pub struct WaitSignal<'a>(Option<&'a AtomicU64>);

impl WaitSignal<'_> {
    pub fn notified(self) -> bool {
        self.0.is_some_and(|signal| signal.load(SeqCst) != 0)
    }
}

// Keep both constructors private. The monitor borrow cannot leave the
// synchronous operation, and a location cannot outlive that borrow.
struct Monitor<'a> {
    agent: &'a Agent<'a>,
}

impl<'a> Monitor<'a> {
    // Only private synchronous core operations run inside this section.
    // Host view lookup, cancellation checks and waker calls stay outside.
    // On contention yield, then revalidate the grant before trying again.
    async fn run<I, T>(
        agent: &'a Agent<'a>,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<I, Fault<Infallible>>,
        operation: impl FnOnce(&mut Self, I) -> Result<T, Fault<Infallible>>,
    ) -> Result<T, Fault<Infallible>>
    where
        I: Copy,
    {
        // The exclusive budget loan must belong to this agent, even for
        // a direct queue operation without a heap or reservation.
        agent.payer.check(budget)?;
        budget
            .fuel(cancel, agent.capacity())
            .await
            .map_err(Stop::fault)?;
        loop {
            budget.fuel(cancel, 1).await.map_err(Stop::fault)?;
            let input = fresh();
            // A refused host loan can cancel the task too.
            budget.poll(cancel).map_err(Stop::fault)?;
            let input = input?;
            if agent
                .queue
                .locked
                .compare_exchange(false, true, SeqCst, SeqCst)
                .is_err()
            {
                let mut yielded = false;
                poll_fn(|cx| {
                    if yielded {
                        return Poll::Ready(());
                    }
                    yielded = true;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                })
                .await;
                continue;
            }
            let mut lock = Self { agent };
            if agent.retired() {
                return Err(Fault::InvalidState);
            }
            return operation(&mut lock, input);
        }
    }

    fn at<'m, 'w>(
        &'m mut self,
        place: Place<'w>,
    ) -> Result<LockedPlace<'m, 'a, 'w>, Fault<Infallible>> {
        if !self.agent.belongs_to(place.queue) {
            return Err(Fault::InvalidState);
        }
        Ok(LockedPlace { lock: self, place })
    }

    fn next(&self, delivery: Delivery) -> Result<Option<NonZeroU32>, Fault<Infallible>> {
        let selected = match delivery {
            Delivery::Selected(batch) => Some(batch),
            Delivery::Local | Delivery::Remote => None,
        };
        let heads = self.notifications(selected)?;
        let head = match delivery {
            Delivery::Selected(_) | Delivery::Local => heads.local,
            Delivery::Remote => heads.remote,
        };
        Ok(head.map(|head| head.token))
    }

    /// Observe each delivery queue once. Removal must borrow its head
    /// under the same monitor that will free the slot.
    fn notifications(
        &self,
        selected: Option<LocalBatch>,
    ) -> Result<Notifications<'_>, Fault<Infallible>> {
        let mut heads = Notifications::default();
        let mut remaining = 0_u32;
        // Async tokens increase strictly with each registration by this
        // agent, even across slot reuse. Break batch ties by token.
        for slot in self.agent.queue.slots {
            if !self.agent.owns(slot) {
                continue;
            }
            let id = slot.batch.load(SeqCst);
            if id == 0 {
                continue;
            }
            let Some(token) = NonZeroU32::new(slot.token.load(SeqCst)) else {
                continue;
            };
            let head = if slot.local.load(SeqCst) {
                if selected.is_some_and(|batch| batch.id == id) {
                    remaining = remaining.checked_add(1).ok_or(Fault::Overflow)?;
                }
                &mut heads.local
            } else {
                &mut heads.remote
            };
            if head
                .as_ref()
                .is_none_or(|first| (id, token) < (first.id, first.token))
            {
                *head = Some(Notification { id, token, slot });
            }
        }
        if let Some(batch) = selected
            && (remaining != batch.remaining.get()
                || heads
                    .local
                    .as_ref()
                    .is_none_or(|first| first.id != batch.id))
        {
            return Err(Fault::InvalidState);
        }
        Ok(heads)
    }
}

impl Drop for Monitor<'_> {
    fn drop(&mut self) {
        self.agent.queue.locked.store(false, SeqCst);
    }
}

#[derive(Default)]
struct Notifications<'m> {
    local: Option<Notification<'m>>,
    remote: Option<Notification<'m>>,
}

impl<'m> Notifications<'m> {
    fn select(self, token: NonZeroU32) -> Result<Notification<'m>, Fault<Infallible>> {
        self.local
            .filter(|head| head.token == token)
            .or_else(|| self.remote.filter(|head| head.token == token))
            .ok_or(Fault::InvalidState)
    }
}

struct Notification<'m> {
    id: u64,
    token: NonZeroU32,
    slot: &'m WaitSlot,
}

struct LockedPlace<'m, 'a, 'w> {
    lock: &'m mut Monitor<'a>,
    place: Place<'w>,
}

impl<'a> LockedPlace<'_, 'a, '_> {
    fn register(
        self,
        expected: u64,
        token: NonZeroU32,
    ) -> Result<Admission<()>, Fault<Infallible>> {
        self.append(expected, Some(token), |_| ())
    }

    fn sleep(self, expected: u64) -> Result<Admission<Sleep<'a>>, Fault<Infallible>> {
        let agent = self.lock.agent;
        self.append(expected, None, |slot| Sleep { agent, slot })
    }

    fn notify(self, limit: u32) -> Result<Batch, Fault<Infallible>> {
        let queue = self.lock.agent.queue;
        let id = queue
            .batches
            .load(SeqCst)
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        let mut batch = Batch {
            owner: self.lock.agent.enrollment(),
            count: 0,
            local: 0,
            id,
        };
        for entry in queue.slots {
            if batch.count == limit {
                break;
            }
            let slot = queue
                .slots
                .get(entry.order.load(SeqCst))
                .ok_or(Fault::InvalidState)?;
            let owner = slot.owner.load(SeqCst);
            if owner == 0 || !self.matches(slot) || slot.batch.load(SeqCst) != 0 {
                continue;
            }
            batch.count = batch.count.checked_add(1).ok_or(Fault::Overflow)?;
            let local = owner == self.lock.agent.owner.0.get() && slot.token.load(SeqCst) != 0;
            slot.local.store(local, SeqCst);
            if local {
                batch.local = batch.local.checked_add(1).ok_or(Fault::Overflow)?;
            }
            slot.batch.store(id, SeqCst);
        }
        if batch.count != 0 {
            queue.batches.store(id, SeqCst);
        }
        Ok(batch)
    }

    fn remove(self, token: NonZeroU32, reason: Reason) -> Result<bool, Fault<Infallible>> {
        let slot = match reason {
            Reason::Notify => self.lock.notifications(None)?.select(token)?.slot,
            Reason::Timeout => self.lock.agent.find(token).ok_or(Fault::InvalidState)?,
        };
        if !self.matches(slot) {
            return Err(Fault::InvalidState);
        }
        if reason == Reason::Timeout && slot.batch.load(SeqCst) != 0 {
            return Ok(false);
        }
        slot.owner.store(0, SeqCst);
        Ok(true)
    }

    fn matches(&self, slot: &WaitSlot) -> bool {
        slot.block.load(SeqCst) == self.place.block.get()
            && slot.offset.load(SeqCst) == self.place.offset
    }

    fn append<T>(
        self,
        expected: u64,
        token: Option<NonZeroU32>,
        admitted: impl FnOnce(&'a WaitSlot) -> T,
    ) -> Result<Admission<T>, Fault<Infallible>> {
        let agent = self.lock.agent;
        let place = self.place;
        if place.lane.load() != expected {
            return Ok(Admission::NotEqual);
        }
        // Keep retired promise tokens stale even after slot reuse.
        if token.is_some_and(|token| token.get() <= agent.last.load(SeqCst)) {
            return Err(Fault::InvalidState);
        }
        let slots = agent.queue.slots;
        let Some((index, slot)) = slots
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.owner.load(SeqCst) == 0)
        else {
            return Ok(Admission::Full);
        };
        // Rotate the free index to the tail. Every other index keeps
        // its relative order, including those awaiting remote delivery.
        let mut tail = index;
        for entry in slots.iter().rev() {
            tail = entry.order.swap(tail, SeqCst);
            if tail == index {
                break;
            }
        }
        slot.block.store(place.block.get(), SeqCst);
        slot.offset.store(place.offset, SeqCst);
        if let Some(token) = token {
            agent.last.store(token.get(), SeqCst);
        }
        slot.token.store(token.map_or(0, NonZeroU32::get), SeqCst);
        slot.batch.store(0, SeqCst);
        slot.owner.store(agent.owner.0.get(), SeqCst);
        if agent.retired() {
            slot.owner.store(0, SeqCst);
            return Err(Fault::InvalidState);
        }
        Ok(Admission::Granted(admitted(slot)))
    }
}
/// A registration owned by a suspended synchronous wait.
pub struct Sleep<'a> {
    agent: &'a Agent<'a>,
    slot: &'a WaitSlot,
}

impl Sleep<'_> {
    pub const fn signal(&self) -> WaitSignal<'_> {
        WaitSignal(Some(&self.slot.batch))
    }

    /// Re-enter the critical section after notification or a verified
    /// timeout. Notification wins if it removed this waiter first.
    pub async fn finish(
        self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<Reason, Fault<Infallible>> {
        pin!(Monitor::run(
            self.agent,
            cancel,
            budget,
            || Ok(()),
            |_, ()| {
                let reason = if self.slot.batch.load(SeqCst) == 0 {
                    Reason::Timeout
                } else {
                    Reason::Notify
                };
                drop(self);
                Ok(reason)
            }
        ))
        .await
    }
}

impl Drop for Sleep<'_> {
    fn drop(&mut self) {
        self.slot.owner.store(0, SeqCst);
    }
}
