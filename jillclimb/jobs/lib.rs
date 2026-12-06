//! Promise internal slots and the realm's FIFO of Promise jobs (ECMA-262 §27.5).
//! All guest calls, including property accessors, run on the VM stack.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;

use policy::{Budget, Fault, Host, Resource};
use value::{ObjectId, Value};

pub trait JobHost: Host {
    type JobBuffer: AsRef<[JobSlot]> + AsMut<[JobSlot]>;

    fn job_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::JobBuffer, Self::Error>>;
}

/// Reactions waiting for a promise and ready jobs share one arena. The
/// promise owns a list of dormant reactions. Settlement appends the whole
/// list to the FIFO after checking the job quota, without allocation.
pub struct Jobs<H: JobHost> {
    slots: Option<H::JobBuffer>,
    free: Option<u32>,
    ready: List,
}

impl<H: JobHost> Jobs<H> {
    pub const fn new() -> Self {
        Self {
            slots: None,
            free: None,
            ready: List::EMPTY,
        }
    }

    pub const fn ready(&self) -> u32 {
        self.ready.count
    }

    /// Ensure space for a reaction or a thenable. No promise borrow is needed
    /// during suspension. Both buffers count against peak memory during growth.
    pub async fn reserve(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        if self.free.is_some() {
            return Ok(());
        }
        let old = self.slots.as_ref().map_or(0, |s| s.as_ref().len());
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        if old >= bound {
            return Err(Fault::Overflow);
        }
        let count = old.checked_mul(2).ok_or(Fault::Overflow)?.clamp(1, bound);
        let old_bytes = old
            .checked_mul(size_of::<JobSlot>())
            .ok_or(Fault::Overflow)?;
        budget.charge(host, Resource::Fuel, count)?;
        let (mut buffer, mut memory) = budget
            .storage(host, count, || host.job_buffer(count))
            .await?;
        let slots = buffer.as_mut();
        if let Some(previous) = &self.slots {
            for (out, slot) in slots.iter_mut().zip(previous.as_ref()) {
                memory.check(host)?;
                *out = *slot;
            }
        }
        let mut free = None;
        for (index, slot) in slots.iter_mut().enumerate().skip(old).rev() {
            memory.check(host)?;
            *slot = JobSlot {
                job: None,
                next: free,
            };
            free = Some(u32::try_from(index).map_err(|_| Fault::Overflow)?);
        }
        memory.release(Resource::MemoryBytes, old_bytes)?;
        self.slots = Some(buffer);
        self.free = free;
        memory.keep();
        Ok(())
    }

    /// `PerformPromiseThen`. Non-callable guest handlers are represented by None.
    pub fn then(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        reactions: Reactions,
    ) -> Result<(), Fault<H::Error>> {
        let job = Job::Reaction {
            promise: promise.pair.promise,
            reactions,
        };
        let list = match &mut promise.state {
            State::Pending { reactions, .. } => Some(reactions),
            State::Settled(_) => None,
        };
        self.insert(host, budget, job, list)?;
        promise.handled = true;
        Ok(())
    }

    /// `FulfillPromise` or `RejectPromise` after claiming the resolving pair.
    pub fn settle(
        &mut self,
        host: &H,
        budget: &mut Budget,
        promise: &mut Promise,
        pair: Resolver,
        result: Settlement,
    ) -> Result<(), Fault<H::Error>> {
        let reactions = promise.claimed(pair).ok_or(Fault::InvalidState)?;
        let count = usize::try_from(reactions.count).map_err(|_| Fault::Overflow)?;
        let quota = budget.reserve(host, Resource::Jobs, count)?;
        if count != 0 {
            let slots = self.slots.as_mut().ok_or(Fault::InvalidState)?.as_mut();
            self.ready.append(slots, reactions)?;
        }
        promise.state = State::Settled(result);
        quota.keep();
        Ok(())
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
        then: ObjectId,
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
            Job::Thenable {
                resolver,
                thenable,
                then,
            },
            None,
        )?;
        promise.pair = resolver;
        promise.state = State::Pending {
            reactions,
            claimed: false,
        };
        Ok(())
    }

    /// Inspect a job while preparing any required host storage.
    pub fn peek(&self) -> Result<Option<Job>, Fault<H::Error>> {
        if self.ready.count == 0 {
            return Ok(None);
        }
        let slots = self.slots.as_ref().ok_or(Fault::InvalidState)?.as_ref();
        let slot = slots.get(index(self.ready.first)?).ok_or(Fault::Capacity)?;
        Ok(Some(slot.job.ok_or(Fault::InvalidState)?))
    }

    /// Remove one job before invoking guest code. A callback may enqueue more
    /// jobs, which run after the remainder of the FIFO.
    pub fn pop(&mut self, host: &H, budget: &mut Budget) -> Result<Option<Job>, Fault<H::Error>> {
        budget.check(host)?;
        if self.ready.count == 0 {
            return Ok(None);
        }
        budget.charge(host, Resource::Fuel, 1)?;
        let head = self.ready.first;
        let slots = self.slots.as_mut().ok_or(Fault::InvalidState)?.as_mut();
        let slot = slots.get_mut(index(head)?).ok_or(Fault::Capacity)?;
        let job = slot.job.ok_or(Fault::InvalidState)?;
        let rest = self.ready.rest(slot.next).ok_or(Fault::InvalidState)?;
        budget.release(Resource::Jobs, 1)?;
        self.ready = rest;
        *slot = JobSlot {
            job: None,
            next: self.free,
        };
        self.free = Some(head);
        Ok(Some(job))
    }

    fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        job: Job,
        dormant: Option<&mut List>,
    ) -> Result<(), Fault<H::Error>> {
        let head = self.free.ok_or(Fault::Capacity)?;
        let slots = self.slots.as_mut().ok_or(Fault::Capacity)?.as_mut();
        let pos = index(head)?;
        let free = slots.get(pos).ok_or(Fault::Capacity)?;
        if free.job.is_some() {
            return Err(Fault::InvalidState);
        }
        let next = free.next;
        let quota = budget.reserve(host, Resource::Jobs, usize::from(dormant.is_none()))?;
        let list = dormant.unwrap_or(&mut self.ready);
        list.append(
            slots,
            List {
                first: head,
                last: head,
                count: 1,
            },
        )?;
        *slots.get_mut(pos).ok_or(Fault::Capacity)? = JobSlot {
            job: Some(job),
            next: None,
        };
        self.free = next;
        quota.keep();
        Ok(())
    }
}

impl<H: JobHost> Default for Jobs<H> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Promise {
    pair: Resolver,
    state: State,
    handled: bool,
}

impl Promise {
    pub const fn new(id: ObjectId) -> (Self, Resolver) {
        let pair = Resolver {
            promise: id,
            round: 0,
        };
        let state = State::Pending {
            reactions: List::EMPTY,
            claimed: false,
        };
        (
            Self {
                pair,
                state,
                handled: false,
            },
            pair,
        )
    }

    /// Consume a resolving pair before any observable Get(then). The VM
    /// writes the slot back and reloads it after the getter, which may have
    /// attached additional reactions. Duplicate calls are ignored.
    pub fn claim(&mut self, pair: Resolver) -> bool {
        let State::Pending { claimed, .. } = &mut self.state else {
            return false;
        };
        if *claimed || self.pair != pair {
            return false;
        }
        *claimed = true;
        true
    }

    pub const fn result(self) -> Option<Settlement> {
        match self.state {
            State::Pending { .. } => None,
            State::Settled(result) => Some(result),
        }
    }

    pub const fn handled(self) -> bool {
        self.handled
    }

    fn claimed(self, pair: Resolver) -> Option<List> {
        if self.pair != pair {
            return None;
        }
        match self.state {
            State::Pending {
                reactions,
                claimed: true,
            } => Some(reactions),
            State::Pending { claimed: false, .. } | State::Settled(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Pending { reactions: List, claimed: bool },
    Settled(Settlement),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settlement {
    Fulfilled(Value),
    Rejected(Value),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Function {
    Resolve(Resolver),
    Reject(Resolver),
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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Reactions {
    pub fulfilled: Option<ObjectId>,
    pub rejected: Option<ObjectId>,
    pub capability: Option<Callbacks>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Callbacks {
    pub resolve: ObjectId,
    pub reject: ObjectId,
}

/// Opaque, flat storage for a pending reaction, ready job, or free link.
#[derive(Clone, Copy, Default)]
pub struct JobSlot {
    job: Option<Job>,
    next: Option<u32>,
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

    fn append<E>(&mut self, slots: &mut [JobSlot], other: Self) -> Result<(), Fault<E>> {
        if self.count == 0 {
            *self = other;
            return Ok(());
        }
        let count = self.count.checked_add(other.count).ok_or(Fault::Overflow)?;
        let last = slots.get_mut(index(self.last)?).ok_or(Fault::Capacity)?;
        if self.last == other.last || last.next.is_some() || last.job.is_none() {
            return Err(Fault::InvalidState);
        }
        last.next = Some(other.first);
        self.last = other.last;
        self.count = count;
        Ok(())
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

fn index<E>(slot: u32) -> Result<usize, Fault<E>> {
    usize::try_from(slot).map_err(|_| Fault::Overflow)
}
