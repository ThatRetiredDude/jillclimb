//! Waiter lists for one host-granted agent cluster. Slot storage is
//! borrowed exclusively and block identities are never recycled.
#![no_std]

use core::convert::Infallible;
use core::future::poll_fn;
use core::num::{NonZeroU32, NonZeroU64};
use core::ops::Range;
use core::pin::pin;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use core::task::Poll;

use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_shared_lane::Lane;

/// One cluster's fixed, exclusively initialized wait storage. Each grant
/// charges the full extent. The host chooses capacity before sharing.
pub struct WaitQueue<'a> {
    slots: &'a [WaitSlot],
    locked: AtomicBool,
    agents: AtomicU64,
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
            agents: AtomicU64::new(0),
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

impl Place<'_> {
    fn matches(self, slot: &WaitSlot) -> bool {
        slot.block.load(SeqCst) == self.block.get() && slot.offset.load(SeqCst) == self.offset
    }
}

/// A unique live instance. Only this agent can recover its own tokens.
/// No token or agent identifier is exported in a snapshot.
pub struct Agent<'a> {
    queue: &'a WaitQueue<'a>,
    owner: NonZeroU64,
    last: AtomicU32,
    retired: AtomicBool,
}

impl<'a> Agent<'a> {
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
        let mut previous = queue.agents.load(SeqCst);
        loop {
            budget
                .spend(cancel, Resource::Fuel, 1)
                .map_err(Stop::fault)?;
            let next = previous.checked_add(1).ok_or(Fault::Overflow)?;
            let owner = NonZeroU64::new(next).ok_or(Fault::Overflow)?;
            match queue
                .agents
                .compare_exchange(previous, next, SeqCst, SeqCst)
            {
                Ok(_) => {
                    return Ok(Self {
                        queue,
                        owner,
                        last: AtomicU32::new(0),
                        retired: AtomicBool::new(false),
                    });
                }
                Err(actual) => previous = actual,
            }
        }
    }

    pub fn belongs_to(&self, queue: &WaitQueue<'_>) -> bool {
        ptr::eq(self.queue, queue)
    }

    pub const fn capacity(&self) -> usize {
        self.queue.slots.len()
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
    ) -> Result<Admission<()>, Fault<Infallible>> {
        pin!(self.under_monitor(cancel, budget, fresh, |place| {
            self.append(place, expected, Some(token), |_| ())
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
        pin!(self.under_monitor(cancel, budget, fresh, |place| {
            self.append(place, expected, None, |slot| Sleep {
                agent: self,
                slot: Some(slot),
            })
        }))
        .await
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
        pin!(self.under_monitor(cancel, budget, fresh, |place| {
            if !self.belongs_to(place.queue) {
                return Err(Fault::InvalidState);
            }
            let queue = self.queue;
            let id = queue
                .batches
                .load(SeqCst)
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let mut batch = Batch { count: 0, local: 0 };
            for entry in queue.slots {
                if batch.count == limit {
                    break;
                }
                let slot = queue
                    .slots
                    .get(entry.order.load(SeqCst))
                    .ok_or(Fault::InvalidState)?;
                let owner = slot.owner.load(SeqCst);
                if owner == 0 || !place.matches(slot) || slot.batch.load(SeqCst) != 0 {
                    continue;
                }
                batch.count = batch.count.checked_add(1).ok_or(Fault::Overflow)?;
                let local = owner == self.owner.get() && slot.token.load(SeqCst) != 0;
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
        pin!(self.under_monitor(
            cancel,
            budget,
            || Ok(()),
            |()| {
                let mut next = None;
                for entry in self.queue.slots {
                    let slot = self
                        .queue
                        .slots
                        .get(entry.order.load(SeqCst))
                        .ok_or(Fault::InvalidState)?;
                    if !self.owns(slot) {
                        continue;
                    }
                    let id = slot.batch.load(SeqCst);
                    if id == 0 || slot.local.load(SeqCst) != (delivery == Delivery::Local) {
                        continue;
                    }
                    if let Some(token) = NonZeroU32::new(slot.token.load(SeqCst))
                        && next.is_none_or(|(first, _)| id < first)
                    {
                        next = Some((id, token));
                    }
                }
                Ok(next.map(|(_, token)| token))
            }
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
    ) -> Result<bool, Fault<Infallible>> {
        pin!(self.under_monitor(cancel, budget, fresh, |place| {
            let slot = self.find(token).ok_or(Fault::InvalidState)?;
            if !self.belongs_to(place.queue) || !place.matches(slot) {
                return Err(Fault::InvalidState);
            }
            match (reason, slot.batch.load(SeqCst)) {
                (Reason::Notify, 0) => return Err(Fault::InvalidState),
                (Reason::Timeout, 1..) => return Ok(false),
                (Reason::Timeout, 0) | (Reason::Notify, 1..) => {}
            }
            slot.owner.store(0, SeqCst);
            Ok(true)
        }))
        .await
    }

    fn owns(&self, slot: &WaitSlot) -> bool {
        slot.owner.load(SeqCst) == self.owner.get()
    }

    fn find(&self, token: NonZeroU32) -> Option<&WaitSlot> {
        self.queue
            .slots
            .iter()
            .find(|slot| self.owns(slot) && slot.token.load(SeqCst) == token.get())
    }

    fn append<'s, T>(
        &'s self,
        place: Place<'_>,
        expected: u64,
        token: Option<NonZeroU32>,
        admitted: impl FnOnce(&'s WaitSlot) -> T,
    ) -> Result<Admission<T>, Fault<Infallible>> {
        if !self.belongs_to(place.queue) {
            return Err(Fault::InvalidState);
        }
        if place.lane.load() != expected {
            return Ok(Admission::NotEqual);
        }
        // Keep retired promise tokens stale even after slot reuse.
        if token.is_some_and(|token| token.get() <= self.last.load(SeqCst)) {
            return Err(Fault::InvalidState);
        }
        let slots = self.queue.slots;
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
            self.last.store(token.get(), SeqCst);
        }
        slot.token.store(token.map_or(0, NonZeroU32::get), SeqCst);
        slot.batch.store(0, SeqCst);
        slot.owner.store(self.owner.get(), SeqCst);
        if self.retired.load(SeqCst) {
            slot.owner.store(0, SeqCst);
            return Err(Fault::InvalidState);
        }
        Ok(Admission::Granted(admitted(slot)))
    }

    // Only private synchronous core operations run inside this section.
    // Host view lookup, cancellation checks and waker calls stay outside.
    // On contention yield, then revalidate the grant before trying again.
    async fn under_monitor<I, T>(
        &self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
        fresh: impl Fn() -> Result<I, Fault<Infallible>>,
        mut operation: impl FnMut(I) -> Result<T, Fault<Infallible>>,
    ) -> Result<T, Fault<Infallible>>
    where
        I: Copy,
    {
        budget
            .fuel(cancel, self.capacity())
            .await
            .map_err(Stop::fault)?;
        loop {
            budget.fuel(cancel, 1).await.map_err(Stop::fault)?;
            let input = fresh()?;
            budget.poll(cancel).map_err(Stop::fault)?;
            if self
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
            let result = if self.retired.load(SeqCst) {
                Err(Fault::InvalidState)
            } else {
                operation(input)
            };
            self.queue.locked.store(false, SeqCst);
            return result;
        }
    }

    /// Retire pending async waits once. Synchronous leases own their
    /// slots until drop. Issued owner IDs are never reused.
    pub fn retire(&self) {
        if self.retired.swap(true, SeqCst) {
            return;
        }
        for slot in self.queue.slots {
            if self.owns(slot) && slot.token.load(SeqCst) != 0 {
                // If cleanup races removal, never clear a replacement slot.
                let _previous = slot
                    .owner
                    .compare_exchange(self.owner.get(), 0, SeqCst, SeqCst);
            }
        }
    }
}

impl Drop for Agent<'_> {
    fn drop(&mut self) {
        self.retire();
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
    pub count: u32,
    pub local: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Local,
    Remote,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Notify,
    Timeout,
}

/// A registration owned by a suspended synchronous wait.
pub struct Sleep<'a> {
    agent: &'a Agent<'a>,
    slot: Option<&'a WaitSlot>,
}

impl Sleep<'_> {
    pub fn signal(&self) -> WaitSignal<'_> {
        WaitSignal(self.slot.map(|slot| &slot.batch))
    }

    /// Re-enter the critical section after notification or a verified
    /// timeout. Notification wins if it removed this waiter first.
    pub async fn finish(
        mut self,
        cancel: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<Reason, Fault<Infallible>> {
        pin!(self.agent.under_monitor(
            cancel,
            budget,
            || Ok(()),
            |()| {
                let slot = self.slot.take().ok_or(Fault::InvalidState)?;
                let reason = if slot.batch.load(SeqCst) == 0 {
                    Reason::Timeout
                } else {
                    Reason::Notify
                };
                slot.owner.store(0, SeqCst);
                Ok(reason)
            }
        ))
        .await
    }
}

impl Drop for Sleep<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            slot.owner.store(0, SeqCst);
        }
    }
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
