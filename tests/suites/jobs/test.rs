#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_jobs::{
    Callback, Callbacks, Deadline, Import, Job, JobHost, JobSlot, Jobs, Promise, Reactions,
    RealmTarget, Request, Requests, Resumption, Settlement, Waiter,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_value::{ObjectId, RealmId, StringId, Value};

const CALLBACKS: Callbacks = Callbacks {
    resolve: ObjectId::new(11),
    reject: ObjectId::new(12),
};

#[derive(Default)]
struct Store {
    mode: Mutex<Mode>,
    shorten: Arc<AtomicBool>,
    cancel: AtomicBool,
}

impl Host for Store {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl JobHost for Store {
    type JobBuffer = Slots;

    async fn job_buffer(&self, slots: usize) -> io::Result<Slots> {
        let mode = *self.mode.lock().unwrap();
        let count = match mode {
            Mode::Exact => slots,
            Mode::Short => slots - 1,
            Mode::Long => slots + 1,
            Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Mode::Suspend => pending().await,
            Mode::Cancel => {
                self.cancel.store(true, Relaxed);
                slots
            }
        };
        Ok(Slots {
            data: vec![JobSlot::default(); count],
            shorten: Arc::clone(&self.shorten),
        })
    }
}

struct Slots {
    data: Vec<JobSlot>,
    shorten: Arc<AtomicBool>,
}

impl AsRef<[JobSlot]> for Slots {
    fn as_ref(&self) -> &[JobSlot] {
        let length = self.data.len() - usize::from(self.shorten.load(Relaxed));
        &self.data[..length]
    }
}

impl AsMut<[JobSlot]> for Slots {
    fn as_mut(&mut self) -> &mut [JobSlot] {
        let length = self.data.len() - usize::from(self.shorten.load(Relaxed));
        &mut self.data[..length]
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Exact,
    Short,
    Long,
    Refuse,
    Suspend,
    Cancel,
}

fn poll<T>(future: impl Future<Output = T>) -> Poll<T> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

fn reserve(
    jobs: &mut Jobs<Store>,
    host: &Store,
    budget: &mut Budget,
) -> Result<(), Fault<io::Error>> {
    let Poll::Ready(result) = poll(jobs.reserve(host, budget)) else {
        panic!("unexpected suspension");
    };
    result
}

fn handlers(index: u32) -> Reactions {
    Reactions::Then {
        fulfilled: Some(ObjectId::new(index)),
        rejected: None,
        capability: CALLBACKS,
    }
}

const fn request(i: u32) -> Request {
    let value = Value::Object(ObjectId::new(i));
    Request {
        completion: match i % 3 {
            0 => Resumption::Next(value),
            1 => Resumption::Throw(value),
            _ => Resumption::Return(value),
        },
        callbacks: CALLBACKS,
    }
}

/// Settlement order determines FIFO order across promises. Registrations
/// during the first callback reuse a slot but still run last.
#[test]
fn reactions_keep_order_through_growth_and_reuse() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = Jobs::new();
    let (mut a, first) = Promise::new(ObjectId::new(1));
    let (mut b, second) = Promise::new(ObjectId::new(2));
    for i in 0..8 {
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let target = if i % 2 == 0 { &mut a } else { &mut b };
        jobs.then(&host, &mut budget, target, handlers(i), RealmId::PRIMARY)
            .unwrap();
    }
    assert_eq!(budget.used(Resource::Jobs), 0);
    assert_eq!(jobs.ready(), 0);
    assert!(a.handled() && b.handled());
    for (target, pair) in [(&mut b, second), (&mut a, first)] {
        assert!(target.claim(pair));
        *target = jobs
            .prepare_settlement(*target, pair, Settlement::Fulfilled(Value::Null), |_| {
                Ok(RealmId::PRIMARY)
            })
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(target.result(), Some(Settlement::Fulfilled(Value::Null)));
        assert!(!target.claim(pair));
    }
    assert_eq!(budget.used(Resource::Jobs), 8);
    *host.mode.lock().unwrap() = Mode::Refuse;
    for i in [1, 3, 5, 7, 0, 2, 4, 6, 8] {
        let promise = if i % 2 == 0 {
            first.promise()
        } else {
            second.promise()
        };
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise,
                reactions: handlers(i)
            })
        );
        if i == 1 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(&host, &mut budget, &mut a, handlers(8), RealmId::PRIMARY)
                .unwrap();
        }
    }
    assert_eq!(jobs.pop(&host, &mut budget).unwrap(), None);
    assert_eq!(budget.used(Resource::Jobs), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 8 * size_of::<JobSlot>());
}

/// Thenable assimilation retires the old pair before a reentrant getter.
/// A new pair belongs only to the queued job, and a late throw cannot win.
#[test]
fn one_shot_through_nested_adoption() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = Jobs::new();
    let (mut p, initial) = Promise::new(ObjectId::new(1));
    let mut current = initial;
    for id in 2..1002 {
        assert!(p.claim(current));
        assert!(!p.claim(initial));
        assert!(!p.claim(current));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let thenable = ObjectId::new(id);
        let then = ObjectId::new(1002);
        jobs.adopt(
            &host,
            &mut budget,
            &mut p,
            current,
            thenable,
            Callback {
                function: then,
                realm: RealmId::PRIMARY,
            },
        )
        .unwrap();
        assert!(!p.claim(current));
        assert!(p.result().is_none());
        let job = jobs.pop(&host, &mut budget).unwrap().unwrap();
        let Job::Thenable { resolver, .. } = job else {
            panic!("wrong job")
        };
        assert_eq!(
            job,
            Job::Thenable {
                resolver,
                thenable,
                then
            }
        );
        assert!(!p.claim(resolver));
        assert!(!p.start_thenable(current));
        assert!(p.start_thenable(resolver));
        assert!(!p.start_thenable(resolver));
        current = resolver;
    }
    assert!(p.claim(current));
    let reason = Settlement::Rejected(Value::Number(42.0));
    p = jobs
        .prepare_settlement(p, current, reason, |_| Ok(RealmId::PRIMARY))
        .unwrap()
        .commit(&host, &mut budget)
        .unwrap();
    assert_eq!(p.result(), Some(reason));
    assert!(!p.claim(current));
    assert!(!p.handled());
    assert_eq!(budget.used(Resource::MemoryBytes), size_of::<JobSlot>());
}

/// A resolving pair cannot adopt itself, settle early, or settle another
/// promise. Failed transitions leave the rightful pair usable exactly once.
#[test]
fn only_the_claimed_owner_can_settle() {
    let id = ObjectId::new(1);
    let other = ObjectId::new(2);
    let wrong = Promise::new(other).1;
    let outcome = Settlement::Fulfilled(Value::Undefined);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::<Store>::default();
        let (mut promise, pair) = Promise::new(id);
        let callback = Callback {
            function: other,
            realm: RealmId::PRIMARY,
        };
        assert!(matches!(
            jobs.prepare_settlement(promise, pair, outcome, |_| Ok(RealmId::PRIMARY)),
            Err(Fault::InvalidState)
        ));
        assert!(promise.claim(pair));
        assert!(!promise.valid_idle(id, 2));
        let claimed = promise;
        assert!(matches!(
            jobs.prepare_settlement(promise, wrong, outcome, |_| Ok(RealmId::PRIMARY)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            jobs.adopt(&host, &mut budget, &mut promise, pair, id, callback),
            Err(Fault::InvalidState)
        ));
        assert_eq!(promise, claimed);
        let mut settled = jobs
            .prepare_settlement(promise, pair, outcome, |_| Ok(RealmId::PRIMARY))
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(settled.result(), Some(outcome));
        assert!(!settled.reserve_result(pair));
        assert!(!settled.claim(pair));
        assert_eq!(jobs.capacity(), 0);
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// The ready-job limit is checked for the entire batch before publishing
/// the settlement or any callback. Dormant reactions consume memory only.
#[test]
fn quota_precedes_settlement() {
    let host = Store::default();
    for limit in [0, 1, 2] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Jobs, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (mut p, pair) = Promise::new(ObjectId::new(1));
        for i in 0..2 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(&host, &mut budget, &mut p, handlers(i), RealmId::PRIMARY)
                .unwrap();
        }
        assert!(p.claim(pair));
        let before = p;
        let plan = jobs
            .prepare_settlement(p, pair, Settlement::Fulfilled(Value::Null), |_| {
                Ok(RealmId::PRIMARY)
            })
            .unwrap();
        let result = plan.commit(&host, &mut budget);
        if limit == 2 {
            result.unwrap();
            assert_eq!(budget.used(Resource::Jobs), 2);
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Jobs))));
            assert_eq!(p, before);
            assert_eq!(jobs.ready(), 0);
            assert_eq!(budget.used(Resource::Jobs), 0);
        }
    }
}

/// Invalid capacities, refusal, and dropped storage futures preserve old
/// reactions, release partial reservations, and allow a subsequent retry.
#[test]
fn failed_growth_retains_old_queue() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (mut p, pair) = Promise::new(ObjectId::new(1));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(&host, &mut budget, &mut p, handlers(2), RealmId::PRIMARY)
            .unwrap();
        let owner = ObjectId::new(9);
        let mut requests = Requests::EMPTY;
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.push_request(&host, &mut budget, owner, &mut requests, request(1))
            .unwrap();
        for mode in [Mode::Short, Mode::Long, Mode::Refuse, Mode::Suspend] {
            *host.mode.lock().unwrap() = mode;
            let result = poll(jobs.reserve(&host, &mut budget));
            match mode {
                Mode::Short | Mode::Long => {
                    assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                }
                Mode::Refuse => assert!(
                    matches!(result, Poll::Ready(Err(Fault::Host(e))) if e.kind() == io::ErrorKind::OutOfMemory)
                ),
                Mode::Suspend => assert!(result.is_pending()),
                Mode::Exact | Mode::Cancel => unreachable!(),
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 2 * size_of::<JobSlot>());
            assert_eq!(budget.used(Resource::Jobs), 1);
            assert_eq!(
                jobs.first_request(owner, requests).unwrap(),
                Some(request(1))
            );
        }
        *host.mode.lock().unwrap() = Mode::Exact;
        reserve(&mut jobs, &host, &mut budget).unwrap();
        assert_eq!(
            jobs.pop_request(&host, &mut budget, owner, &mut requests)
                .unwrap(),
            request(1)
        );
        assert!(p.claim(pair));
        let settled = jobs
            .prepare_settlement(p, pair, Settlement::Fulfilled(Value::Null), |_| {
                Ok(RealmId::PRIMARY)
            })
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(settled.result(), Some(Settlement::Fulfilled(Value::Null)));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: pair.promise(),
                reactions: handlers(2)
            })
        );
    }
}

/// Cancellation during a storage request drops provisional memory even
/// when all optional quotas are disabled.
#[test]
fn cancellation_after_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        *host.mode.lock().unwrap() = Mode::Cancel;
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        assert!(matches!(
            reserve(&mut jobs, &host, &mut budget),
            Err(Fault::Cancelled)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// A cancelled request must finish when polled again even if the host
/// future would otherwise stay pending forever.
#[test]
fn cancel_while_suspended() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        *host.mode.lock().unwrap() = Mode::Suspend;
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        {
            let mut request = pin!(jobs.reserve(&host, &mut budget));
            let mut context = Context::from_waker(Waker::noop());
            assert!(request.as_mut().poll(&mut context).is_pending());
            host.cancel.store(true, Relaxed);
            assert!(matches!(
                request.as_mut().poll(&mut context),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Count both buffers during growth. An exact three-slot replacement
/// must work at a peak limit of five slots even if doubling would fail.
#[test]
fn exact_capacity_at_peak_memory_boundary() {
    let host = Store::default();
    for (allowed, count) in [(0, 0), (3, 2), (5, 3)] {
        let mut policy = Policy::permissive();
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(allowed * size_of::<JobSlot>()),
        );
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (mut p, _) = Promise::new(ObjectId::new(0));
        for i in 0..count {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(&host, &mut budget, &mut p, handlers(i), RealmId::PRIMARY)
                .unwrap();
        }
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            usize::try_from(count).unwrap() * size_of::<JobSlot>()
        );
        assert!(matches!(
            reserve(&mut jobs, &host, &mut budget),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        ));
    }
}

/// Intrinsic disposal promises ignore stale resolution, retain the rejection
/// identity and queue a later reaction directly without a thenable job.
#[test]
fn completed_promises() {
    let host = Store::default();
    let id = ObjectId::new(1);
    let other = ObjectId::new(2);
    let reason = Value::Object(other);
    let (_, stale) = Promise::new(id);
    for (result, expected) in [
        (Ok(()), Settlement::Fulfilled(Value::Undefined)),
        (Err(reason), Settlement::Rejected(reason)),
    ] {
        let mut budget = Budget::new(&Policy::default());
        let mut jobs = Jobs::new();
        let mut promise = Promise::completed(id, result);
        assert!(!promise.claim(stale));
        assert!(!promise.start_thenable(stale));
        assert!(promise.valid_idle(id, 3));
        assert!(!promise.valid_idle(other, 3));
        assert_eq!(promise.result(), Some(expected));
        assert!(!promise.handled());
        assert_eq!(promise.dormant().count(), 0);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let reactions = Reactions::Then {
            fulfilled: None,
            rejected: None,
            capability: CALLBACKS,
        };
        jobs.then(
            &host,
            &mut budget,
            &mut promise,
            reactions,
            RealmId::PRIMARY,
        )
        .unwrap();
        assert!(promise.handled());
        assert_eq!(promise.result(), Some(expected));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: id,
                reactions,
            })
        );
        assert_eq!(jobs.ready(), 0);
    }
}

/// Generator FIFOs coexist with the one runnable FIFO across arena growth.
/// Mismatched owners cannot take or append another generator's request.
#[test]
fn independent_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (a, b) = (ObjectId::new(1), ObjectId::new(2));
        let (mut one, mut two) = (Requests::EMPTY, Requests::EMPTY);
        let mut settled = Promise::completed(ObjectId::new(3), Ok(()));
        for i in 0..12 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, a, &mut one, request(i))
                .unwrap();
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, b, &mut two, request(11 - i))
                .unwrap();
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(
                &host,
                &mut budget,
                &mut settled,
                handlers(i),
                RealmId::PRIMARY,
            )
            .unwrap();
        }
        assert_eq!(jobs.ready(), 12);
        assert!(matches!(
            jobs.first_request(a, two),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            jobs.pop_request(&host, &mut budget, b, &mut one),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            jobs.push_request(&host, &mut budget, a, &mut two, request(0)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Jobs), 36);
        *host.mode.lock().unwrap() = Mode::Refuse;
        for i in 0..12 {
            assert_eq!(one.count(), 12 - i);
            assert_eq!(
                jobs.pop_request(&host, &mut budget, b, &mut two).unwrap(),
                request(11 - i)
            );
            assert_eq!(jobs.first_request(a, one).unwrap(), Some(request(i)));
            assert_eq!(
                jobs.pop_request(&host, &mut budget, a, &mut one).unwrap(),
                request(i)
            );
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, b, &mut two, request(i))
                .unwrap();
            let Some(Job::Reaction { reactions, .. }) = jobs.pop(&host, &mut budget).unwrap()
            else {
                panic!("missing ready job")
            };
            assert_eq!(reactions, handlers(i));
        }
        assert_eq!(jobs.pop(&host, &mut budget).unwrap(), None);
        assert_eq!(budget.used(Resource::Jobs), 12);
        for i in 0..12 {
            assert_eq!(
                jobs.pop_request(&host, &mut budget, b, &mut two).unwrap(),
                request(i)
            );
        }
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(one, Requests::EMPTY);
        assert_eq!(two, Requests::EMPTY);
    }
}

/// A saved dormant list cannot be settled against a vacant slot,
/// a generator request, an import or a reaction with a different owner.
#[test]
fn mismatched_lists_leave_both_queues_intact() {
    let id = ObjectId::new(1);
    let other = ObjectId::new(2);
    let realm = RealmId::PRIMARY;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::<Store>::default();
        let (mut promise, pair) = Promise::new(id);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(&host, &mut budget, &mut promise, handlers(3), realm)
            .unwrap();
        assert!(promise.claim(pair));
        let outcome = Settlement::Fulfilled(Value::Null);
        let reject = |queue: &mut Jobs<Store>| {
            assert!(matches!(
                queue.prepare_settlement(promise, pair, outcome, |_| panic!(
                    "unexpected handler selection"
                )),
                Err(Fault::InvalidState)
            ));
        };

        let mut other_budget = Budget::new(&policy);
        let mut queue = Jobs::<Store>::default();
        reject(&mut queue);
        assert!(matches!(
            promise.dormant().next(&queue),
            Err(Fault::InvalidState)
        ));
        reserve(&mut queue, &host, &mut other_budget).unwrap();
        let mut requests = Requests::EMPTY;
        queue
            .push_request(&host, &mut other_budget, other, &mut requests, request(4))
            .unwrap();
        reject(&mut queue);
        assert!(matches!(
            promise.dormant().next(&queue),
            Err(Fault::InvalidState)
        ));
        let saved = requests;
        let mut empty = Jobs::<Store>::default();
        assert!(matches!(
            empty.pop_request(&host, &mut other_budget, other, &mut requests),
            Err(Fault::InvalidState)
        ));
        assert_eq!(requests, saved);
        assert_eq!(other_budget.used(Resource::Jobs), 1);
        assert_eq!(
            queue
                .pop_request(&host, &mut other_budget, other, &mut requests)
                .unwrap(),
            request(4)
        );

        let load = Import {
            promise: other,
            referrer: 0,
            name: jillclimb_value::ModuleName::source(StringId::new(0)),
        };
        let (mut import, _) = Promise::new(other);
        queue
            .import(&host, &mut other_budget, &mut import, load)
            .unwrap();
        reject(&mut queue);
        assert_eq!(
            queue.pop(&host, &mut other_budget).unwrap(),
            Some(Job::Import(load))
        );
        let mut settled = Promise::completed(other, Ok(()));
        queue
            .then(&host, &mut other_budget, &mut settled, handlers(6), realm)
            .unwrap();
        reject(&mut queue);
        assert_eq!(
            queue.pop(&host, &mut other_budget).unwrap(),
            Some(Job::Reaction {
                promise: other,
                reactions: handlers(6),
            })
        );
        assert_eq!(other_budget.used(Resource::Jobs), 0);

        let settled = jobs
            .prepare_settlement(promise, pair, outcome, |_| Ok(realm))
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(settled.result(), Some(outcome));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: id,
                reactions: handlers(3),
            })
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Requests stay charged while the generator awaits another promise.
/// Quota exhaustion must leave all preceding requests intact.
#[test]
fn requests_are_charged_while_dormant() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1, 2] {
            let host = Store::default();
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let mut jobs = Jobs::new();
            let owner = ObjectId::new(0);
            let mut requests = Requests::EMPTY;
            for _ in 0..limit {
                reserve(&mut jobs, &host, &mut budget).unwrap();
                jobs.push_request(&host, &mut budget, owner, &mut requests, request(0))
                    .unwrap();
            }
            let before = requests;
            reserve(&mut jobs, &host, &mut budget).unwrap();
            assert!(matches!(
                jobs.push_request(&host, &mut budget, owner, &mut requests, request(1)),
                Err(Fault::Exhausted(Resource::Jobs))
            ));
            assert_eq!(budget.used(Resource::Jobs), limit);
            assert_eq!(requests, before);
            assert_eq!(jobs.ready(), 0);
        }
    }
}

/// Appending through an outdated tail cannot fork a generator's request
/// list. A failed append releases its job charge and leaves the slot free.
#[test]
fn stale_generator_tail_cannot_overwrite_the_next_request() {
    let owner = ObjectId::new(4);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::<Store>::default();
        let mut queue = Requests::EMPTY;
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.push_request(&host, &mut budget, owner, &mut queue, request(1))
            .unwrap();
        let mut stale = queue;
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.push_request(&host, &mut budget, owner, &mut queue, request(2))
            .unwrap();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        assert!(matches!(
            jobs.push_request(&host, &mut budget, owner, &mut stale, request(3)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(stale.count(), 1);
        assert_eq!(budget.used(Resource::Jobs), 2);
        jobs.push_request(&host, &mut budget, owner, &mut queue, request(3))
            .unwrap();
        for index in 1..=3 {
            assert_eq!(
                jobs.pop_request(&host, &mut budget, owner, &mut queue)
                    .unwrap(),
                request(index)
            );
        }
        assert_eq!(queue, Requests::EMPTY);
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Even a missing slot beyond the queue head invalidates the view.
/// A failed read or pop leaves the FIFO and its charges intact for retry.
#[test]
fn later_queue_capacity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let owner = ObjectId::new(0);
        let mut requests = Requests::EMPTY;
        for i in 0..2 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, owner, &mut requests, request(i))
                .unwrap();
        }
        let before = requests;
        let capacity = jobs.capacity();
        host.shorten.store(true, Relaxed);
        assert_eq!(jobs.capacity(), capacity);
        assert!(matches!(
            jobs.first_request(owner, requests),
            Err(Fault::Capacity)
        ));
        assert!(matches!(
            jobs.pop_request(&host, &mut budget, owner, &mut requests),
            Err(Fault::Capacity)
        ));
        assert_eq!(requests, before);
        assert_eq!(budget.used(Resource::Jobs), 2);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            capacity * size_of::<JobSlot>()
        );
        host.shorten.store(false, Relaxed);
        for i in 0..2 {
            assert_eq!(
                jobs.pop_request(&host, &mut budget, owner, &mut requests)
                    .unwrap(),
                request(i)
            );
        }
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Failed, cancelled and abandoned captures leave the pending list intact.
/// A retry selects every handler again and publishes the realms atomically.
#[test]
fn interrupted_realm_selection() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (mut promise, pair) = Promise::new(ObjectId::new(8));
        for id in 1..=3 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(
                &host,
                &mut budget,
                &mut promise,
                handlers(id),
                RealmId::PRIMARY,
            )
            .unwrap();
        }
        assert!(promise.claim(pair));
        let fulfilled = Settlement::Fulfilled(Value::Null);
        let failed = jobs.prepare_settlement(promise, pair, fulfilled, |target| {
            if let RealmTarget::Handler { function, .. } = target
                && function == ObjectId::new(2)
            {
                return Err(Fault::Capacity);
            }
            Ok(RealmId::new(77))
        });
        assert!(matches!(failed, Err(Fault::Capacity)));
        let abandoned = jobs.prepare_settlement(promise, pair, fulfilled, |_| Ok(RealmId::new(88)));
        abandoned.unwrap();
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        let mut dormant = promise.dormant();
        for id in 1..=3 {
            assert_eq!(
                dormant.next(&jobs).unwrap(),
                Some(Job::Reaction {
                    promise: pair.promise(),
                    reactions: handlers(id)
                })
            );
        }
        assert_eq!(dormant.next(&jobs).unwrap(), None);
        let result = Settlement::Rejected(Value::Null);
        let captured = jobs
            .prepare_settlement(promise, pair, result, |target| {
                assert_eq!(target, RealmTarget::Direct(CALLBACKS.reject));
                Ok(RealmId::new(44))
            })
            .unwrap();
        promise = captured.commit(&host, &mut budget).unwrap();
        assert_eq!(promise.result(), Some(result));
        for _ in 1..=3 {
            assert_eq!(
                jobs.peek().unwrap().unwrap().context.realm,
                RealmId::new(44)
            );
            assert!(jobs.pop(&host, &mut budget).unwrap().is_some());
        }
        assert_eq!(budget.used(Resource::Jobs), 0);

        let (mut promise, pair) = Promise::new(ObjectId::new(9));
        jobs.then(
            &host,
            &mut budget,
            &mut promise,
            handlers(4),
            RealmId::PRIMARY,
        )
        .unwrap();
        assert!(promise.claim(pair));
        let captured = jobs
            .prepare_settlement(promise, pair, fulfilled, |_| Ok(RealmId::new(99)))
            .unwrap();
        host.cancel.store(true, Relaxed);
        assert!(matches!(
            captured.commit(&host, &mut budget),
            Err(Fault::Cancelled)
        ));
        host.cancel.store(false, Relaxed);
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(promise.dormant().count(), 1);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    }
}

/// Aliased resolving pairs stay inert until a checked wake. Only a
/// finite wait releases a job charge, exactly once and before claiming.
#[test]
fn atomic_resolver_requires_wake() {
    let id = ObjectId::new(5);
    let pair = Promise::new(id).1;
    let wrong = Promise::new(ObjectId::new(4)).1;
    let host = Store::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(1));
        for deadline in [None, Deadline::from_millis(1)] {
            let mut budget = Budget::new(&policy);
            let jobs = usize::from(deadline.is_some());
            budget.charge(&host, Resource::Jobs, jobs).unwrap();
            let wait = Waiter {
                buffer: ObjectId::new(2),
                byte_offset: 0,
                resolve: ObjectId::new(6),
                deadline,
            };
            let mut promise = Promise::waiting(id, wait).unwrap();
            assert!(!promise.claim(pair));
            assert!(matches!(
                promise.wake::<io::Error>(&mut budget, wrong),
                Err(Fault::InvalidState)
            ));
            assert_eq!(promise.waiter(), Some(wait));
            assert_eq!(budget.used(Resource::Jobs), jobs);
            promise.wake::<io::Error>(&mut budget, pair).unwrap();
            assert_eq!(budget.used(Resource::Jobs), 0);
            assert!(matches!(
                promise.wake::<io::Error>(&mut budget, pair),
                Err(Fault::InvalidState)
            ));
            assert!(promise.claim(pair));
            assert!(!promise.claim(pair));
            budget.check(&host).unwrap();
        }
    }
}

/// Inline wait metadata must fit the existing object payload. Deadlines
/// include the Unix epoch and retain signed order up to the overflow marker.
#[test]
fn ordered_deadlines_fit_the_heap_slot() {
    assert!(size_of::<Promise>() <= 48);
    assert_eq!(size_of::<Option<Deadline>>(), size_of::<i64>());
    let edge = 8_640_000_000_000_000;
    let mut previous = None;
    for millis in [-edge + 1, -1, 0, 1, edge, i64::MAX] {
        let at = Deadline::from_millis(millis).unwrap();
        assert_eq!(at.as_millis(), millis);
        assert!(previous.is_none_or(|prev| prev < at));
        previous = Some(at);
    }
    assert_eq!(previous, Some(Deadline::BEYOND_CLOCK));
    for millis in [i64::MIN, -edge, edge + 1, i64::MAX - 1] {
        assert!(Deadline::from_millis(millis).is_none());
    }
}

/// Imports withhold the resolving pair through loading and dormant
/// registrations. Completion follows jobs made ready by the module body.
#[test]
fn import_completion_owns_the_initial_pair() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let id = ObjectId::new(3);
        let (mut promise, pair) = Promise::new(id);
        let load = Import {
            promise: id,
            referrer: 2,
            name: jillclimb_value::ModuleName::source(StringId::new(1)),
        };
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.import(&host, &mut budget, &mut promise, load).unwrap();
        assert!(!pair.issued(promise));
        assert!(!promise.claim(pair));
        assert_eq!(promise.start_imported(), None);
        assert!(!promise.start_thenable(pair));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(
            &host,
            &mut budget,
            &mut promise,
            handlers(11),
            RealmId::PRIMARY,
        )
        .unwrap();
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Import(load))
        );

        let other = ObjectId::new(4);
        let mut evaluated = Promise::completed(other, Ok(()));
        jobs.then(
            &host,
            &mut budget,
            &mut evaluated,
            handlers(12),
            RealmId::PRIMARY,
        )
        .unwrap();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let result = Ok(ObjectId::new(5));
        jobs.imported(&host, &mut budget, &mut promise, result)
            .unwrap();
        assert!(!pair.issued(promise));
        assert!(!promise.claim(pair));
        assert!(matches!(
            jobs.imported(&host, &mut budget, &mut promise, result),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: other,
                reactions: handlers(12)
            })
        );
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Imported {
                promise: id,
                result
            })
        );
        assert_eq!(promise.start_imported(), Some(pair));
        assert_eq!(promise.start_imported(), None);
        assert!(pair.issued(promise));
        assert!(promise.claim(pair));
        let result = Settlement::Fulfilled(Value::Number(2.0));
        promise = jobs
            .prepare_settlement(promise, pair, result, |_| Ok(RealmId::PRIMARY))
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(promise.result(), Some(result));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: id,
                reactions: handlers(11)
            })
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// A failed queue admission leaves the pair and ready queue unchanged.
/// Freeing a load slot does not waive the separate completion quota.
#[test]
fn import_quota_at_each_transfer() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1] {
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let host = Store::default();
            let mut jobs = Jobs::new();
            let mut budget = Budget::new(&policy);
            let id = ObjectId::new(1);
            let request = Import {
                promise: id,
                referrer: 0,
                name: jillclimb_value::ModuleName::source(StringId::new(0)),
            };
            let (mut promise, _) = Promise::new(id);
            reserve(&mut jobs, &host, &mut budget).unwrap();
            if limit != 0 {
                jobs.import(&host, &mut budget, &mut promise, request)
                    .unwrap();
                jobs.pop(&host, &mut budget).unwrap();
                let mut other = Promise::completed(ObjectId::new(2), Ok(()));
                jobs.then(
                    &host,
                    &mut budget,
                    &mut other,
                    handlers(11),
                    RealmId::PRIMARY,
                )
                .unwrap();
                reserve(&mut jobs, &host, &mut budget).unwrap();
            }
            let before = promise;
            let head = jobs.peek().unwrap();
            let result = if limit == 0 {
                jobs.import(&host, &mut budget, &mut promise, request)
            } else {
                jobs.imported(&host, &mut budget, &mut promise, Err(Value::Null))
            };
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Jobs))));
            assert_eq!(promise, before);
            assert_eq!(jobs.peek().unwrap(), head);
            assert_eq!(budget.used(Resource::Jobs), limit);
        }
    }
}

/// A failed reservation of an import's evaluation cannot release its
/// resolving pair or attach it to an unrelated or unhandled evaluation.
#[test]
fn import_resolution_rejects_incompatible_evaluations() {
    let id = ObjectId::new(1);
    let other = ObjectId::new(2);
    let namespace = ObjectId::new(3);
    let request = Import {
        promise: id,
        referrer: 0,
        name: jillclimb_value::ModuleName::source(StringId::new(0)),
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::<Store>::default();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let (mut import, pair) = Promise::new(id);
        let (mut wrong, producer) = Promise::new(other);
        assert!(matches!(
            jobs.import(&host, &mut budget, &mut wrong, request),
            Err(Fault::InvalidState)
        ));
        assert!(wrong.claim(producer));
        jobs.import(&host, &mut budget, &mut import, request)
            .unwrap();
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Import(request))
        );
        let owner = import;
        assert!(matches!(
            jobs.await_import(&host, &mut budget, &mut import, &mut wrong, namespace),
            Err(Fault::InvalidState)
        ));
        assert_eq!(import, owner);
        assert_eq!(budget.used(Resource::Jobs), 0);
        let unhandled = Promise::completed(other, Err(Value::Null));
        let mut evaluation = unhandled;
        jobs.await_import(&host, &mut budget, &mut import, &mut evaluation, namespace)
            .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 1);
        let Some(Job::ImportReaction(reaction)) = jobs.pop(&host, &mut budget).unwrap() else {
            panic!("missing import reaction")
        };
        assert_eq!(reaction.start(&mut import, &unhandled), None);
        assert!(!import.claim(pair));
        assert_eq!(
            reaction.start(&mut import, &evaluation),
            Some((pair, Err(Value::Null)))
        );
        assert!(import.claim(pair));
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// A failed realm selection cannot publish a prefix of an evaluation's
/// reactions. Retrying captures the callback realm and preserves the
/// primary realm and FIFO position of the import completion.
#[test]
fn retry_mixed_import_reactions() {
    let primary = RealmId::PRIMARY;
    let foreign = RealmId::new(9);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let request = Import {
            promise: ObjectId::new(1),
            referrer: 0,
            name: jillclimb_value::ModuleName::source(StringId::new(0)),
        };
        let (mut import, pair) = Promise::new(request.promise);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.import(&host, &mut budget, &mut import, request)
            .unwrap();
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Import(request))
        );

        let id = ObjectId::new(2);
        let namespace = ObjectId::new(3);
        let (mut evaluation, producer) = Promise::new(id);
        let reactions = handlers(11);
        jobs.then(&host, &mut budget, &mut evaluation, reactions, primary)
            .unwrap();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.await_import(&host, &mut budget, &mut import, &mut evaluation, namespace)
            .unwrap();
        assert!(evaluation.claim(producer));
        let result = Settlement::Fulfilled(Value::Undefined);
        assert!(matches!(
            jobs.prepare_settlement(evaluation, producer, result, |_| Ok(foreign)),
            Err(Fault::InvalidState)
        ));
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert!(!pair.issued(import));

        evaluation = jobs
            .prepare_settlement(evaluation, producer, result, |target| {
                Ok(match target {
                    RealmTarget::Handler { .. } => foreign,
                    RealmTarget::Direct(_) => primary,
                })
            })
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 2);
        assert_eq!(jobs.peek().unwrap().unwrap().context.realm, foreign);
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                promise: id,
                reactions
            })
        );
        assert_eq!(jobs.peek().unwrap().unwrap().context.realm, primary);
        let Some(Job::ImportReaction(reaction)) = jobs.pop(&host, &mut budget).unwrap() else {
            panic!("expected the import completion")
        };
        assert_eq!(
            reaction.start(&mut import, &evaluation),
            Some((pair, Ok(namespace)))
        );
        assert_eq!(reaction.start(&mut import, &evaluation), None);
        assert!(import.claim(pair));
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}
