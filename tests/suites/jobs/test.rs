#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_jobs::{
    Callback, Callbacks, Deadline, Import, Job, JobHost, JobSlot, Jobs, OwnedJobs, Promise,
    Reactions, RealmTarget, Request, Requests, Resumption, Settlement, Waiter,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_value::{ObjectId, RealmId, StringId, Value};

const CALLBACKS: Callbacks = Callbacks {
    resolve: ObjectId::new(11),
    reject: ObjectId::new(12),
};

type Store = Service<()>;
type Ready<const SOURCE: u8> = (
    OwnedJobs<Service<(), SOURCE>>,
    jillclimb_policy::OwnedBudget,
    jillclimb_jobs::QueueOwner,
    jillclimb_jobs::Dispatch,
);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Key;

impl jillclimb_jobs::StoredRequestKey for Key {}

#[derive(Default)]
struct Service<K, const SOURCE: u8 = 0> {
    key: std::marker::PhantomData<fn() -> K>,
    mode: Mutex<Mode>,
    shorten: Arc<AtomicBool>,
    swap: Arc<AtomicUsize>,
    replay: Arc<Mutex<JobSlot>>,
    retire: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    stop_on_read: Arc<AtomicBool>,
}

impl<K, const SOURCE: u8> Host for Service<K, SOURCE> {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl<K, const SOURCE: u8> JobHost for Service<K, SOURCE> {
    type RequestOwner = K;
    type JobBuffer = Slots;

    fn request_arenas() -> &'static jillclimb_jobs::RequestArenas {
        static ARENAS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        static LEFT: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        static RIGHT: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        static FIRST_ROWS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        static SECOND_ROWS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        match SOURCE {
            0 => &ARENAS,
            1 => &LEFT,
            2 => &RIGHT,
            3 => &FIRST_ROWS,
            4 => &SECOND_ROWS,
            _ => unreachable!(),
        }
    }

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
            data: std::iter::repeat_with(JobSlot::default)
                .take(count)
                .collect(),
            shorten: Arc::clone(&self.shorten),
            swap: Arc::clone(&self.swap),
            replay: Arc::clone(&self.replay),
            retire: Arc::clone(&self.retire),
            cancel: Arc::clone(&self.cancel),
            stop_on_read: Arc::clone(&self.stop_on_read),
        })
    }
}

struct Slots {
    data: Vec<JobSlot>,
    shorten: Arc<AtomicBool>,
    swap: Arc<AtomicUsize>,
    replay: Arc<Mutex<JobSlot>>,
    retire: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    stop_on_read: Arc<AtomicBool>,
}

impl Drop for Slots {
    fn drop(&mut self) {
        if self.retire.swap(false, Relaxed) {
            *self.replay.lock().unwrap() = core::mem::take(&mut self.data[0]);
            panic!("retiring job storage");
        }
    }
}

impl AsRef<[JobSlot]> for Slots {
    fn as_ref(&self) -> &[JobSlot] {
        if self.stop_on_read.load(Relaxed) {
            self.cancel.store(true, Relaxed);
        }
        let length = self.data.len() - usize::from(self.shorten.load(Relaxed));
        &self.data[..length]
    }
}

impl AsMut<[JobSlot]> for Slots {
    fn as_mut(&mut self) -> &mut [JobSlot] {
        if self.stop_on_read.load(Relaxed) {
            self.cancel.store(false, Relaxed);
        }
        let target = self.swap.swap(0, Relaxed);
        if target == usize::MAX {
            core::mem::swap(&mut self.data[0], &mut self.replay.lock().unwrap());
        } else if target != 0 {
            self.data.swap(0, target);
        }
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

fn reserve<K, const SOURCE: u8>(
    jobs: &mut Jobs<Service<K, SOURCE>>,
    host: &Service<K, SOURCE>,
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
    let mut jobs = OwnedJobs::new();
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
            .prepare_settlement(
                &host,
                &mut budget,
                *target,
                pair,
                Settlement::Fulfilled(Value::Null),
                |_| Ok(RealmId::PRIMARY),
            )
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
                source: None,
                realm: RealmId::PRIMARY,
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
    let mut jobs = OwnedJobs::new();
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
                source: None,
                resolver,
                thenable,
                then: Callback {
                    function: then,
                    realm: RealmId::PRIMARY
                }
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
        .prepare_settlement(&host, &mut budget, p, current, reason, |_| {
            Ok(RealmId::PRIMARY)
        })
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
        let mut jobs = OwnedJobs::<Store>::default();
        let (mut promise, pair) = Promise::new(id);
        let callback = Callback {
            function: other,
            realm: RealmId::PRIMARY,
        };
        assert!(matches!(
            jobs.prepare_settlement(&host, &mut budget, promise, pair, outcome, |_| Ok(
                RealmId::PRIMARY
            )),
            Err(Fault::InvalidState)
        ));
        assert!(promise.claim(pair));
        assert!(!promise.valid_idle(id, 2));
        let claimed = promise;
        assert!(matches!(
            jobs.prepare_settlement(&host, &mut budget, promise, wrong, outcome, |_| Ok(
                RealmId::PRIMARY
            )),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            jobs.adopt(&host, &mut budget, &mut promise, pair, id, callback),
            Err(Fault::InvalidState)
        ));
        assert_eq!(promise, claimed);
        let mut settled = jobs
            .prepare_settlement(&host, &mut budget, promise, pair, outcome, |_| {
                Ok(RealmId::PRIMARY)
            })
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
        let mut jobs = OwnedJobs::new();
        let (mut p, pair) = Promise::new(ObjectId::new(1));
        for i in 0..2 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(&host, &mut budget, &mut p, handlers(i), RealmId::PRIMARY)
                .unwrap();
        }
        assert!(p.claim(pair));
        let before = p;
        let plan = jobs
            .prepare_settlement(
                &host,
                &mut budget,
                p,
                pair,
                Settlement::Fulfilled(Value::Null),
                |_| Ok(RealmId::PRIMARY),
            )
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
        let mut jobs = OwnedJobs::new();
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
                jobs.first_request(owner, &requests).unwrap(),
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
            .prepare_settlement(
                &host,
                &mut budget,
                p,
                pair,
                Settlement::Fulfilled(Value::Null),
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(settled.result(), Some(Settlement::Fulfilled(Value::Null)));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: RealmId::PRIMARY,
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
        let mut jobs = OwnedJobs::new();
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
        let mut jobs = OwnedJobs::new();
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
        let mut jobs = OwnedJobs::new();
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
        let mut jobs = OwnedJobs::new();
        let mut promise = Promise::completed(id, result);
        assert!(!promise.claim(stale));
        assert!(!promise.start_thenable(stale));
        assert!(promise.valid_idle(id, 3));
        assert!(!promise.valid_idle(other, 3));
        assert_eq!(promise.result(), Some(expected));
        assert!(!promise.handled());
        assert_eq!(promise.dormant(&jobs).count().unwrap(), 0);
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
                source: None,
                realm: RealmId::PRIMARY,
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
        let mut jobs = OwnedJobs::new();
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
            jobs.first_request(a, &two),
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
            assert_eq!(jobs.first_request(a, &one).unwrap(), Some(request(i)));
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
        let mut jobs = OwnedJobs::<Store>::default();
        let (mut promise, pair) = Promise::new(id);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(&host, &mut budget, &mut promise, handlers(3), realm)
            .unwrap();
        assert!(promise.claim(pair));
        let outcome = Settlement::Fulfilled(Value::Null);
        let reject = |queue: &mut Jobs<Store>, payer: &mut Budget| {
            assert!(matches!(
                queue.prepare_settlement(&host, payer, promise, pair, outcome, |_| panic!(
                    "unexpected handler selection"
                )),
                Err(Fault::InvalidState)
            ));
        };

        let mut other_budget = Budget::new(&policy);
        let mut queue = OwnedJobs::<Store>::default();
        reject(&mut queue, &mut other_budget);
        assert!(matches!(
            promise.dormant(&queue).read(),
            Err(Fault::InvalidState)
        ));
        reserve(&mut queue, &host, &mut other_budget).unwrap();
        let mut requests = Requests::EMPTY;
        queue
            .push_request(&host, &mut other_budget, other, &mut requests, request(4))
            .unwrap();
        reject(&mut queue, &mut other_budget);
        assert!(matches!(
            promise.dormant(&queue).read(),
            Err(Fault::InvalidState)
        ));
        let saved = format!("{requests:?}");
        let mut empty = OwnedJobs::<Store>::default();
        assert!(matches!(
            empty.pop_request(&host, &mut other_budget, other, &mut requests),
            Err(Fault::InvalidState)
        ));
        assert_eq!(format!("{requests:?}"), saved);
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
        import
            .edit()
            .import(
                &mut queue,
                &host,
                &mut other_budget,
                load.referrer,
                load.name,
            )
            .unwrap();
        reject(&mut queue, &mut other_budget);
        assert_eq!(
            queue.pop(&host, &mut other_budget).unwrap(),
            Some(Job::Import(load))
        );
        let mut settled = Promise::completed(other, Ok(()));
        queue
            .then(&host, &mut other_budget, &mut settled, handlers(6), realm)
            .unwrap();
        reject(&mut queue, &mut other_budget);
        // A ready cell cannot stand in for a dormant head.
        let mut stale = promise.dormant(&queue);
        assert!(matches!(stale.read(), Err(Fault::InvalidState)));
        assert!(matches!(stale.count(), Err(Fault::InvalidState)));
        assert_eq!(promise.dormant(&jobs).count().unwrap(), 1);
        assert_eq!(
            queue.pop(&host, &mut other_budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: RealmId::PRIMARY,
                promise: other,
                reactions: handlers(6),
            })
        );
        assert_eq!(other_budget.used(Resource::Jobs), 0);

        let settled = jobs
            .prepare_settlement(&host, &mut budget, promise, pair, outcome, |_| Ok(realm))
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(settled.result(), Some(outcome));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: RealmId::PRIMARY,
                promise: id,
                reactions: handlers(3),
            })
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Requests stay charged while the generator awaits another promise.
/// Equal object and row numbers cannot authorize a foreign or recycled list.
#[test]
fn dormant_registration_belongs_to_one_list() {
    assert_eq!(size_of::<JobSlot>(), 56);
    let host = Store::default();
    let realm = RealmId::PRIMARY;
    let id = ObjectId::new(1);
    let result = Settlement::Fulfilled(Value::Null);
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    let (mut old, pair) = Promise::new(id);
    reserve(&mut jobs, &host, &mut budget).unwrap();
    jobs.then(&host, &mut budget, &mut old, handlers(2), realm)
        .unwrap();
    assert!(old.claim(pair));
    let check = |jobs: &mut OwnedJobs<Store>, budget: &mut Budget| {
        let (mut current, pair) = Promise::new(id);
        reserve(jobs, &host, budget).unwrap();
        jobs.then(&host, budget, &mut current, handlers(3), realm)
            .unwrap();
        reserve(jobs, &host, budget).unwrap();
        let mut stale = old;
        assert!(matches!(old.dormant(jobs).read(), Err(Fault::InvalidState)));
        assert!(matches!(
            jobs.then(&host, budget, &mut stale, handlers(4), realm),
            Err(Fault::InvalidState)
        ));
        assert_eq!(stale, old);
        assert!(matches!(
            jobs.prepare_settlement(&host, budget, old, pair, result, |_| panic!(
                "unexpected selection"
            )),
            Err(Fault::InvalidState)
        ));
        assert!(current.claim(pair));
        jobs.prepare_settlement(&host, budget, current, pair, result, |_| Ok(realm))
            .unwrap()
            .commit(&host, budget)
            .unwrap();
        assert_eq!(
            jobs.pop(&host, budget).unwrap(),
            Some(Job::Reaction {
                promise: id,
                reactions: handlers(3),
                realm,
                source: None
            })
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    };
    check(&mut OwnedJobs::new(), &mut Budget::new(&Policy::default()));
    jobs.prepare_settlement(&host, &mut budget, old, pair, result, |_| Ok(realm))
        .unwrap()
        .commit(&host, &mut budget)
        .unwrap();
    jobs.pop(&host, &mut budget).unwrap();
    check(&mut jobs, &mut budget);
}

/// Quota exhaustion must leave all preceding requests intact.
#[test]
fn requests_are_charged_while_dormant() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1, 2] {
            let host = Store::default();
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let mut jobs = OwnedJobs::new();
            let owner = ObjectId::new(0);
            let mut requests = Requests::EMPTY;
            for _ in 0..limit {
                reserve(&mut jobs, &host, &mut budget).unwrap();
                jobs.push_request(&host, &mut budget, owner, &mut requests, request(0))
                    .unwrap();
            }
            let before = format!("{requests:?}");
            reserve(&mut jobs, &host, &mut budget).unwrap();
            assert!(matches!(
                jobs.push_request(&host, &mut budget, owner, &mut requests, request(1)),
                Err(Fault::Exhausted(Resource::Jobs))
            ));
            assert_eq!(budget.used(Resource::Jobs), limit);
            assert_eq!(format!("{requests:?}"), before);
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
        let host = Service::<Key>::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = OwnedJobs::<Service<Key>>::default();
        let mut queue = Requests::owned(Key);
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
        assert_eq!(queue, Requests::owned(Key));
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
        let mut jobs = OwnedJobs::new();
        let owner = ObjectId::new(0);
        let mut requests = Requests::EMPTY;
        for i in 0..2 {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, owner, &mut requests, request(i))
                .unwrap();
        }
        let before = format!("{requests:?}");
        let capacity = jobs.capacity();
        host.shorten.store(true, Relaxed);
        assert_eq!(jobs.capacity(), capacity);
        assert!(matches!(
            jobs.first_request(owner, &requests),
            Err(Fault::Capacity)
        ));
        assert!(matches!(
            jobs.pop_request(&host, &mut budget, owner, &mut requests),
            Err(Fault::Capacity)
        ));
        assert_eq!(format!("{requests:?}"), before);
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
        let mut jobs = OwnedJobs::new();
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
        let failed =
            jobs.prepare_settlement(&host, &mut budget, promise, pair, fulfilled, |target| {
                if let RealmTarget::Handler { function, .. } = target
                    && function == ObjectId::new(2)
                {
                    return Err(Fault::Capacity);
                }
                Ok(RealmId::new(77))
            });
        assert!(matches!(failed, Err(Fault::Capacity)));
        let abandoned =
            jobs.prepare_settlement(&host, &mut budget, promise, pair, fulfilled, |_| {
                Ok(RealmId::new(88))
            });
        abandoned.unwrap();
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        let mut dormant = promise.dormant(&jobs);
        for id in 1..=3 {
            assert_eq!(
                dormant.read().unwrap(),
                Some(jillclimb_jobs::Dormant::Reaction {
                    promise: pair.promise(),
                    reactions: handlers(id)
                })
            );
        }
        assert_eq!(dormant.read().unwrap(), None);
        let result = Settlement::Rejected(Value::Null);
        let captured = jobs
            .prepare_settlement(&host, &mut budget, promise, pair, result, |target| {
                assert_eq!(target, RealmTarget::Direct(CALLBACKS.reject));
                Ok(RealmId::new(44))
            })
            .unwrap();
        promise = captured.commit(&host, &mut budget).unwrap();
        assert_eq!(promise.result(), Some(result));
        for _ in 1..=3 {
            assert_eq!(jobs.peek().unwrap().unwrap().realm(), RealmId::new(44));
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
            .prepare_settlement(&host, &mut budget, promise, pair, fulfilled, |_| {
                Ok(RealmId::new(99))
            })
            .unwrap();
        host.cancel.store(true, Relaxed);
        assert!(matches!(
            captured.commit(&host, &mut budget),
            Err(Fault::Cancelled)
        ));
        host.cancel.store(false, Relaxed);
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(promise.dormant(&jobs).count().unwrap(), 1);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    }
}

/// Aliased resolving pairs stay inert until the correct wait has ended.
#[test]
fn atomic_resolver_requires_wake() {
    let id = ObjectId::new(5);
    let pair = Promise::new(id).1;
    let wrong = Promise::new(ObjectId::new(4)).1;
    for deadline in [None, Deadline::from_millis(1)] {
        let wait = Waiter {
            buffer: ObjectId::new(2),
            byte_offset: 0,
            resolve: ObjectId::new(6),
            deadline,
        };
        let mut promise = Promise::waiting(id, wait).unwrap();
        assert!(!promise.claim(pair));
        assert_eq!(promise.woken(wrong), None);
        assert_eq!(promise.waiter(), Some(wait));
        let mut woken = promise.woken(pair).unwrap();
        assert_eq!(woken.woken(pair), None);
        assert!(woken.claim(pair));
        assert!(!woken.claim(pair));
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
        let mut jobs = OwnedJobs::new();
        let id = ObjectId::new(3);
        let (mut promise, pair) = Promise::new(id);
        let load = Import {
            promise: id,
            referrer: 2,
            name: jillclimb_value::ModuleName::source(StringId::new(1)),
        };
        reserve(&mut jobs, &host, &mut budget).unwrap();
        promise
            .edit()
            .import(&mut jobs, &host, &mut budget, load.referrer, load.name)
            .unwrap();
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
        jobs.imported(&(), &host, &mut budget, &mut promise, result)
            .unwrap();
        assert!(!pair.issued(promise));
        assert!(!promise.claim(pair));
        assert!(matches!(
            jobs.imported(&(), &host, &mut budget, &mut promise, result),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: RealmId::PRIMARY,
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
            .prepare_settlement(&host, &mut budget, promise, pair, result, |_| {
                Ok(RealmId::PRIMARY)
            })
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(promise.result(), Some(result));
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: RealmId::PRIMARY,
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
            let mut jobs = OwnedJobs::new();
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
                promise
                    .edit()
                    .import(
                        &mut jobs,
                        &host,
                        &mut budget,
                        request.referrer,
                        request.name,
                    )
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
                promise.edit().import(
                    &mut jobs,
                    &host,
                    &mut budget,
                    request.referrer,
                    request.name,
                )
            } else {
                jobs.imported(&(), &host, &mut budget, &mut promise, Err(Value::Null))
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
        let mut jobs = OwnedJobs::<Store>::default();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let (mut import, pair) = Promise::new(id);
        let (mut wrong, producer) = Promise::new(other);
        assert!(wrong.claim(producer));
        assert!(matches!(
            wrong.edit().import(
                &mut jobs,
                &host,
                &mut budget,
                request.referrer,
                request.name
            ),
            Err(Fault::InvalidState)
        ));
        import
            .edit()
            .import(
                &mut jobs,
                &host,
                &mut budget,
                request.referrer,
                request.name,
            )
            .unwrap();
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Import(request))
        );
        let owner = import;
        assert!(matches!(
            jobs.await_import(&(), &host, &mut budget, &mut import, &mut wrong, namespace),
            Err(Fault::InvalidState)
        ));
        assert_eq!(import, owner);
        assert_eq!(budget.used(Resource::Jobs), 0);
        let unhandled = Promise::completed(other, Err(Value::Null));
        let mut evaluation = unhandled;
        jobs.await_import(
            &(),
            &host,
            &mut budget,
            &mut import,
            &mut evaluation,
            namespace,
        )
        .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 1);
        let Some(Job::ImportReaction { reaction, .. }) = jobs.pop(&host, &mut budget).unwrap()
        else {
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
        let mut jobs = OwnedJobs::new();
        let request = Import {
            promise: ObjectId::new(1),
            referrer: 0,
            name: jillclimb_value::ModuleName::source(StringId::new(0)),
        };
        let (mut import, pair) = Promise::new(request.promise);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        import
            .edit()
            .import(
                &mut jobs,
                &host,
                &mut budget,
                request.referrer,
                request.name,
            )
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
        jobs.await_import(
            &(),
            &host,
            &mut budget,
            &mut import,
            &mut evaluation,
            namespace,
        )
        .unwrap();
        assert!(evaluation.claim(producer));
        let result = Settlement::Fulfilled(Value::Undefined);
        assert!(matches!(
            jobs.prepare_settlement(&host, &mut budget, evaluation, producer, result, |_| Ok(
                foreign
            )),
            Err(Fault::InvalidState)
        ));
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert!(!pair.issued(import));

        evaluation = jobs
            .prepare_settlement(&host, &mut budget, evaluation, producer, result, |target| {
                Ok(match target {
                    RealmTarget::Handler { .. } => foreign,
                    RealmTarget::Direct(_) => primary,
                })
            })
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 2);
        assert_eq!(jobs.peek().unwrap().unwrap().realm(), foreign);
        assert_eq!(
            jobs.pop(&host, &mut budget).unwrap(),
            Some(Job::Reaction {
                source: None,
                realm: foreign,
                promise: id,
                reactions
            })
        );
        assert_eq!(jobs.peek().unwrap().unwrap().realm(), primary);
        let Some(Job::ImportReaction { reaction, .. }) = jobs.pop(&host, &mut budget).unwrap()
        else {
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

/// Matching slot numbers and local object ids cannot authorize a foreign queue.
#[test]
fn moved_queue_must_still_belong_to_its_arena() {
    let host = Store::default();
    let owner = ObjectId::new(1);
    let policy = Policy::default();
    let (mut a, mut b) = (OwnedJobs::new(), OwnedJobs::new());
    let (mut ba, mut bb) = (Budget::new(&policy), Budget::new(&policy));
    let (mut qa, mut qb) = (Requests::EMPTY, Requests::EMPTY);
    reserve(&mut a, &host, &mut ba).unwrap();
    reserve(&mut b, &host, &mut bb).unwrap();
    a.push_request(&host, &mut ba, owner, &mut qa, request(1))
        .unwrap();
    b.push_request(&host, &mut bb, owner, &mut qb, request(2))
        .unwrap();
    assert!(matches!(
        b.pop_request(&host, &mut bb, owner, &mut qa),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        b.first_request(owner, &qa),
        Err(Fault::InvalidState)
    ));
    reserve(&mut b, &host, &mut bb).unwrap();
    assert!(matches!(
        b.push_request(&host, &mut bb, owner, &mut qa, request(3)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(ba.used(Resource::Jobs), 1);
    assert_eq!(bb.used(Resource::Jobs), 1);
    let mut moved = a;
    assert_eq!(
        moved.pop_request(&host, &mut ba, owner, &mut qa).unwrap(),
        request(1)
    );
    assert_eq!(
        b.pop_request(&host, &mut bb, owner, &mut qb).unwrap(),
        request(2)
    );
    assert_eq!(qa, Requests::EMPTY);
    assert_eq!(qb, Requests::EMPTY);
    assert_eq!(ba.used(Resource::Jobs), 0);
    assert_eq!(bb.used(Resource::Jobs), 0);
}

/// A host that swaps writable slots cannot dequeue a dormant head or tail.
/// Only the successful retry spends fuel and releases the job.
#[test]
fn writable_head_must_be_ready() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for displaced in 1..=2 {
            let mut budget = Budget::new(&policy);
            let mut jobs = OwnedJobs::new();
            let mut ready = Promise::completed(ObjectId::new(1), Ok(()));
            let (mut pending, pair) = Promise::new(ObjectId::new(2));
            for n in 0..=displaced {
                let promise = if n == 0 { &mut ready } else { &mut pending };
                reserve(&mut jobs, &host, &mut budget).unwrap();
                jobs.then(&host, &mut budget, promise, handlers(3), RealmId::PRIMARY)
                    .unwrap();
            }
            let expected = jobs.peek().unwrap().unwrap();
            host.swap.store(displaced, Relaxed);
            let fuel = budget.used(Resource::Fuel);
            let wrong = jobs.pop(&host, &mut budget);
            assert_eq!(budget.used(Resource::Fuel), fuel);
            assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
            assert!(matches!(jobs.peek(), Err(Fault::InvalidState)));
            assert_eq!(budget.used(Resource::Jobs), 1);
            host.swap.store(displaced, Relaxed);
            assert_eq!(jobs.pop(&host, &mut budget).unwrap(), Some(expected));
            assert_eq!(budget.used(Resource::Fuel), fuel + 1);
            assert!(pending.claim(pair));
            let result = Settlement::Fulfilled(Value::Null);
            let settled = jobs
                .prepare_settlement(&host, &mut budget, pending, pair, result, |_| {
                    Ok(RealmId::PRIMARY)
                })
                .unwrap()
                .commit(&host, &mut budget)
                .unwrap();
            assert_eq!(settled.result(), Some(result));
            for _ in 0..displaced {
                assert!(matches!(jobs.pop(&host, &mut budget).unwrap(),
                    Some(Job::Reaction { promise, .. }) if promise == pair.promise()));
            }
            assert_eq!(budget.used(Resource::Jobs), 0);
        }
    }
}

/// The arena's meter follows it through growth, dormant registration,
/// settlement, dequeue and reuse of a vacated slot.
#[test]
fn ready_and_dormant_reactions_share_the_arena_payer() {
    let host = Store::default();
    let policy = Policy::default();
    let mut jobs = OwnedJobs::new();
    let mut owner = Budget::new(&policy);
    let mut other = Budget::new(&policy);
    let mut foreign = OwnedJobs::new();
    reserve(&mut jobs, &host, &mut owner).unwrap();
    reserve(&mut foreign, &host, &mut other).unwrap();
    let id = ObjectId::new(1);
    let (mut promise, pair) = Promise::new(id);
    assert!(matches!(
        jobs.then(
            &host,
            &mut other,
            &mut promise,
            handlers(1),
            RealmId::PRIMARY
        ),
        Err(Fault::InvalidState)
    ));
    assert!(!promise.handled());
    jobs.then(
        &host,
        &mut owner,
        &mut promise,
        handlers(1),
        RealmId::PRIMARY,
    )
    .unwrap();
    assert!(promise.claim(pair));
    let result = Settlement::Fulfilled(Value::Null);
    assert!(matches!(
        jobs.prepare_settlement(&host, &mut other, promise, pair, result, |_| unreachable!()),
        Err(Fault::InvalidState)
    ));
    let select = |_| Ok(RealmId::PRIMARY);
    let plan = jobs
        .prepare_settlement(&host, &mut owner, promise, pair, result, select)
        .unwrap();
    assert!(matches!(
        plan.commit(&host, &mut other),
        Err(Fault::InvalidState)
    ));
    assert_eq!(jobs.ready(), 0);
    jobs.prepare_settlement(&host, &mut owner, promise, pair, result, select)
        .unwrap()
        .commit(&host, &mut owner)
        .unwrap();
    assert_eq!(jobs.ready(), 1);
    assert_eq!(owner.used(Resource::Jobs), 1);
    assert_eq!(other.used(Resource::Jobs), 0);
    assert!(matches!(
        reserve(&mut jobs, &host, &mut other),
        Err(Fault::InvalidState)
    ));
    let mut requests = Requests::EMPTY;
    foreign
        .push_request(&host, &mut other, id, &mut requests, request(2))
        .unwrap();
    assert!(matches!(
        jobs.pop(&host, &mut other),
        Err(Fault::InvalidState)
    ));
    assert!(jobs.pop(&host, &mut owner).unwrap().is_some());
    let mut spare = Requests::EMPTY;
    assert!(matches!(
        jobs.push_request(&host, &mut other, id, &mut spare, request(3)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(owner.used(Resource::Jobs), 0);
    assert_eq!(
        foreign
            .pop_request(&host, &mut other, id, &mut requests)
            .unwrap(),
        request(2)
    );
    assert_eq!(other.used(Resource::Jobs), 0);
}

/// Retirement cannot publish a larger table without its free list and charge.
#[test]
fn retiring_job_storage_preserves_requests_and_spare_capacity() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    let owner = ObjectId::new(9);
    let mut requests = Requests::EMPTY;
    reserve(&mut jobs, &host, &mut budget).unwrap();
    jobs.push_request(&host, &mut budget, owner, &mut requests, request(0))
        .unwrap();
    host.retire.store(true, Relaxed);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reserve(&mut jobs, &host, &mut budget)
    }))
    .unwrap_err();
    assert_eq!(jobs.capacity(), 2);
    assert_eq!(budget.used(Resource::MemoryBytes), 2 * size_of::<JobSlot>());
    assert_eq!(budget.used(Resource::Jobs), 1);
    let fuel = budget.used(Resource::Fuel);
    reserve(&mut jobs, &host, &mut budget).unwrap();
    assert_eq!(budget.used(Resource::Fuel), fuel);
    // A host retaining the retired row cannot acquire a second live request.
    host.swap.store(usize::MAX, Relaxed);
    assert!(matches!(
        jobs.pop_request(&host, &mut budget, owner, &mut requests),
        Err(Fault::InvalidState)
    ));
    host.swap.store(usize::MAX, Relaxed);
    jobs.push_request(&host, &mut budget, owner, &mut requests, request(1))
        .unwrap();
    for expected in [request(0), request(1)] {
        assert_eq!(
            jobs.pop_request(&host, &mut budget, owner, &mut requests)
                .unwrap(),
            expected
        );
    }
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// Even at the same slot and generator ID, a foreign request cannot dequeue.
#[test]
fn foreign_request_slot() {
    let host = Store::default();
    let policy = Policy::default();
    let mut one = Budget::new(&policy);
    let mut two = Budget::new(&policy);
    let mut a = OwnedJobs::new();
    let mut b = OwnedJobs::new();
    let owner = ObjectId::new(9);
    let mut qa = Requests::EMPTY;
    let mut qb = Requests::EMPTY;
    reserve(&mut a, &host, &mut one).unwrap();
    reserve(&mut b, &host, &mut two).unwrap();
    a.push_request(&host, &mut one, owner, &mut qa, request(1))
        .unwrap();
    b.push_request(&host, &mut two, owner, &mut qb, request(2))
        .unwrap();
    host.swap.store(usize::MAX, Relaxed);
    assert!(matches!(
        a.pop_request(&host, &mut one, owner, &mut qa),
        Err(Fault::InvalidState)
    ));
    host.swap.store(usize::MAX, Relaxed);
    let result = b.pop_request(&host, &mut two, owner, &mut qb);
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(qb.count(), 1);
    assert_eq!(two.used(Resource::Jobs), 1);
    assert!(matches!(
        b.first_request(owner, &qb),
        Err(Fault::InvalidState)
    ));
    let old_capacity = b.capacity();
    let old_bytes = two.used(Resource::MemoryBytes);
    assert!(matches!(
        reserve(&mut b, &host, &mut two),
        Err(Fault::InvalidState)
    ));
    assert_eq!(b.capacity(), old_capacity);
    assert_eq!(two.used(Resource::MemoryBytes), old_bytes);
    host.swap.store(usize::MAX, Relaxed);
    assert_eq!(
        b.pop_request(&host, &mut two, owner, &mut qb).unwrap(),
        request(2)
    );
    host.swap.store(usize::MAX, Relaxed);
    assert_eq!(
        a.pop_request(&host, &mut one, owner, &mut qa).unwrap(),
        request(1)
    );
}

/// Compact storage retains every value kind, including NaN payloads and signed zero.
#[test]
fn stored_request_values() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    let owner = ObjectId::new(9);
    let mut queue = Requests::EMPTY;
    reserve(&mut jobs, &host, &mut budget).unwrap();
    for value in [
        Value::Undefined,
        Value::Null,
        Value::Boolean(true),
        Value::String(StringId::new(u32::MAX)),
        Value::Object(owner),
        Value::Symbol(jillclimb_value::SymbolId::new(42)),
        Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(5)),
        Value::Number(-0.0),
        Value::Number(f64::from_bits(0x7ff0_0000_0000_0001)),
    ] {
        let request = Request {
            completion: Resumption::Return(value),
            callbacks: CALLBACKS,
        };
        jobs.push_request(&host, &mut budget, owner, &mut queue, request)
            .unwrap();
        let actual = jobs
            .pop_request(&host, &mut budget, owner, &mut queue)
            .unwrap();
        assert_eq!(actual.callbacks, CALLBACKS);
        match (request.completion, actual.completion) {
            (Resumption::Return(Value::Number(a)), Resumption::Return(Value::Number(b))) => {
                assert_eq!(a.to_bits(), b.to_bits())
            }
            (expected, got) => assert_eq!(got, expected),
        }
    }
}

/// The same promise and slot in another arena cannot redirect a ready callback.
#[test]
fn foreign_ready_slot() {
    let host = Store::default();
    check_slot_exchange(&host, &host);
}

/// Two issuers grant identical first row numbers. A displaced slot must
/// fail even during a new selection, before the caller presents a receipt.
#[test]
fn independent_ready_slot() {
    let first = Service::<(), 3>::default();
    let second = Service::<(), 4> {
        replay: Arc::clone(&first.replay),
        ..Default::default()
    };
    check_slot_exchange(&first, &second);
}

fn check_slot_exchange<const A: u8, const B: u8>(left: &Service<(), A>, right: &Service<(), B>) {
    let policy = Policy::default();
    let mut a = ready_reaction(left, &policy, 3);
    let mut b = ready_reaction(right, &policy, 4);
    // Displace A's row with empty storage, then displace B's row with A's.
    displace(left, &mut a);
    displace(right, &mut b);
    // Return both rows. The original preparations still drain once.
    recover_slot(right, &mut b);
    recover_slot(left, &mut a);
}

fn displace<const SOURCE: u8>(host: &Service<(), SOURCE>, ready: &mut Ready<SOURCE>) {
    let (queue, budget, owner, prepared) = ready;
    host.swap.store(usize::MAX, Relaxed);
    assert!(matches!(
        queue.dispatch(&(), owner, host, budget, *prepared),
        Err(Fault::InvalidState)
    ));
    let next = queue.peek();
    assert!(matches!(next, Err(Fault::InvalidState)), "{next:?}");
    assert!(matches!(queue.select(), Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Jobs), 1);
}

fn recover_slot<const SOURCE: u8>(host: &Service<(), SOURCE>, ready: &mut Ready<SOURCE>) {
    let (queue, budget, owner, prepared) = ready;
    host.swap.store(usize::MAX, Relaxed);
    queue.dispatch(&(), owner, host, budget, *prepared).unwrap();
    assert_eq!(budget.used(Resource::Jobs), 0);
    assert!(queue.peek().unwrap().is_none());
}

/// Ending a turn before source publication must keep its already charged
/// jobs reachable without exposing them under another turn's authority.
#[test]
fn interrupted_capture_keeps_pending_jobs() {
    for forget in [false, true] {
        check_interrupted_turn(forget, false);
        check_interrupted_turn(forget, true);
    }
}

fn check_interrupted_turn(forget: bool, compact: bool) {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    if compact {
        // Leave a hole ahead of the charged job so both its slot and
        // the objects it references move during collection.
        let mut first = Promise::completed(ObjectId::new(1), Ok(()));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(
            &host,
            &mut budget,
            &mut first,
            handlers(3),
            RealmId::PRIMARY,
        )
        .unwrap();
    }
    let (mut promise, pair) = Promise::new(ObjectId::new(2));
    assert!(promise.claim(pair));
    {
        let mut capture = jobs.capture().unwrap();
        let queue = capture.jobs();
        reserve(queue, &host, &mut budget).unwrap();
        queue
            .adopt(
                &host,
                &mut budget,
                &mut promise,
                pair,
                ObjectId::new(4),
                Callback {
                    function: ObjectId::new(6),
                    realm: RealmId::PRIMARY,
                },
            )
            .unwrap();
        if compact {
            assert!(queue.pop(&host, &mut budget).unwrap().is_some());
        }
        if forget {
            std::mem::forget(capture);
        }
    }
    if compact {
        use jillclimb_gc::{Gc, GcSlot, Space};
        let count = jobs.capacity();
        let mut scratch = vec![GcSlot::default(); 7 + count];
        let mut gc = Gc::new(&mut scratch, [7, 0, 0, 0, 0, 0, count, 0], &|| false).unwrap();
        let trace = plan(&mut jobs, &mut gc);
        assert_eq!(gc.mapped(Space::Job, 1).unwrap(), Some(0));
        trace.compact(&mut gc, &mut budget).unwrap();
        promise.gc(&mut gc).unwrap();
    }
    assert_eq!(budget.used(Resource::Jobs), 1);
    assert_eq!(jobs.ready(), 0);
    assert!(jobs.needs_source());
    let origin = jillclimb_module_owner::source(jillclimb_value::CodeId(1));
    let fuel = budget.used(Resource::Fuel);
    let result = poll(jobs.publish(&host, &mut budget, Some(origin)));
    assert!(
        matches!(result, Poll::Ready(Err(Fault::InvalidState))),
        "{result:?}"
    );
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let mut wrong = Budget::new(&Policy::default());
    assert!(matches!(
        poll(jobs.publish(&host, &mut wrong, None)),
        Poll::Ready(Err(Fault::InvalidState))
    ));
    assert_eq!(wrong.used(Resource::Fuel), 0);
    assert!(matches!(jobs.capture(), Err(Fault::InvalidState)));
    assert!(matches!(
        poll(jobs.publish(&host, &mut budget, None)),
        Poll::Ready(Ok(()))
    ));
    assert!(!jobs.needs_source());
    assert_eq!(jobs.ready(), 1);
    let expected = if compact { (1, 2, 3) } else { (2, 4, 6) };
    assert!(matches!(
        jobs.pop(&host, &mut budget).unwrap(),
        Some(Job::Thenable { resolver, thenable, then, source: None })
            if resolver.promise() == promise.id()
                && (promise.id().index(), thenable.index(), then.function.index()) == expected
    ));
    assert_eq!(budget.used(Resource::Jobs), 0);
    jobs.capture().unwrap();
}

fn plan<'a>(
    jobs: &'a mut Jobs<Store>,
    gc: &mut jillclimb_gc::Gc<'_>,
) -> jillclimb_jobs::JobTrace<'a, Store> {
    let trace = jobs.gc_roots(gc).unwrap();
    while let Some((space, id)) = gc.pop().unwrap() {
        if space == jillclimb_gc::Space::Job {
            trace.visit(id, gc).unwrap();
        }
    }
    gc.plan().unwrap();
    trace
}

#[test]
fn interrupted_request_remap_can_retry() {
    use jillclimb_gc::{Gc, GcSlot};
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    let mut requests = Requests::EMPTY;
    let id = ObjectId::new(1);
    // Free slot zero while the next two requests are still linked.
    for n in 0..3 {
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.push_request(&host, &mut budget, id, &mut requests, request(n))
            .unwrap();
    }
    assert_eq!(
        jobs.pop_request(&host, &mut budget, id, &mut requests)
            .unwrap(),
        request(0)
    );
    let count = jobs.capacity();
    let mut slots = vec![GcSlot::default(); 13 + count];
    let polls = AtomicUsize::new(2);
    let cancel = || polls.fetch_add(1, Relaxed) == 1;
    let mut gc = Gc::new(&mut slots, [13, 0, 0, 0, 0, 0, count, 0], &cancel).unwrap();
    for n in 0..13 {
        gc.object(ObjectId::new(n)).unwrap();
    }
    requests.gc(&mut gc).unwrap();
    let trace = plan(&mut jobs, &mut gc);
    polls.store(0, Relaxed);
    assert!(matches!(requests.gc(&mut gc), Err(Fault::Cancelled)));
    assert_eq!(budget.used(Resource::Jobs), 2);
    requests.gc(&mut gc).unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    // Once mapped, the same list cannot interpret dense indices as old slots.
    assert!(matches!(requests.gc(&mut gc), Err(Fault::InvalidState)));
    for n in 1..3 {
        assert_eq!(
            jobs.pop_request(&host, &mut budget, id, &mut requests)
                .unwrap(),
            request(n)
        );
    }
    assert_eq!(budget.used(Resource::Jobs), 0);
}

#[test]
fn interrupted_callback_remap_keeps_both_targets() {
    use jillclimb_gc::{Gc, GcSlot};
    let original = Callbacks {
        resolve: ObjectId::new(2),
        reject: ObjectId::new(3),
    };
    let mut callbacks = original;
    let mut slots = [GcSlot::default(); 4];
    let polls = AtomicUsize::new(2);
    let cancel = || polls.fetch_add(1, Relaxed) == 1;
    let mut gc = Gc::new(&mut slots, [4, 0, 0, 0, 0, 0, 0, 0], &cancel).unwrap();
    // Moving resolve twice would select this unrelated object's new slot.
    gc.object(ObjectId::new(1)).unwrap();
    callbacks.gc(&mut gc).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    polls.store(0, Relaxed);
    assert!(matches!(callbacks.gc(&mut gc), Err(Fault::Cancelled)));
    assert_eq!(callbacks, original);
    callbacks.gc(&mut gc).unwrap();
    assert_eq!(callbacks.resolve, ObjectId::new(1));
    assert_eq!(callbacks.reject, ObjectId::new(2));

    let finally = |targets: Callbacks| jillclimb_jobs::Function::Finally {
        ctor: targets.resolve,
        callback: targets.reject,
        rejected: true,
    };
    let mut function = finally(original);
    polls.store(0, Relaxed);
    assert!(matches!(function.gc(&mut gc), Err(Fault::Cancelled)));
    assert_eq!(function, finally(original));
    function.gc(&mut gc).unwrap();
    assert_eq!(function, finally(callbacks));
}

#[test]
fn stopped_promise_remap_keeps_the_resolving_identity() {
    use jillclimb_gc::{Gc, GcSlot};
    let mut promise = Promise::completed(ObjectId::new(2), Err(Value::Object(ObjectId::new(4))));
    let original = promise;
    let mut slots = [GcSlot::default(); 5];
    let polls = AtomicUsize::new(2);
    let cancel = || polls.fetch_add(1, Relaxed) == 1;
    let mut gc = Gc::new(&mut slots, [5, 0, 0, 0, 0, 0, 0, 0], &cancel).unwrap();
    promise.gc(&mut gc).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    polls.store(0, Relaxed);
    assert!(matches!(promise.gc(&mut gc), Err(Fault::Cancelled)));
    assert_eq!(promise, original);
    promise.gc(&mut gc).unwrap();
    assert_eq!(
        promise,
        Promise::completed(ObjectId::new(0), Err(Value::Object(ObjectId::new(1))))
    );
}

/// Equal capacities and a shared payer cannot make another plan
/// authoritative for a live generator's requests.
#[test]
fn sibling_plan_cannot_refund_live_requests() {
    use jillclimb_gc::{Gc, GcSlot};
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut donor = OwnedJobs::new();
        let mut jobs = OwnedJobs::new();
        reserve(&mut donor, &host, &mut budget).unwrap();
        reserve(&mut jobs, &host, &mut budget).unwrap();
        let count = donor.capacity();
        assert_eq!(jobs.capacity(), count);
        let id = ObjectId::new(1);
        let mut requests = Requests::EMPTY;
        jobs.push_request(&host, &mut budget, id, &mut requests, request(0))
            .unwrap();
        let lengths = [13, 0, 0, 0, 0, 0, count, 0];
        let mut empty = vec![GcSlot::default(); 13 + count];
        let mut other = Gc::new(&mut empty, lengths, &|| false).unwrap();
        let donor = plan(&mut donor, &mut other);
        let mut scratch = vec![GcSlot::default(); 13 + count];
        for wrong_payer in [false, true] {
            let mut gc = Gc::new(&mut scratch, lengths, &|| false).unwrap();
            requests.gc(&mut gc).unwrap();
            let trace = plan(&mut jobs, &mut gc);
            let result = if wrong_payer {
                trace.compact(&mut gc, &mut Budget::new(&policy))
            } else {
                trace.compact(&mut other, &mut budget)
            };
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(budget.used(Resource::Jobs), 1);
            assert_eq!(jobs.first_request(id, &requests).unwrap(), Some(request(0)));
        }
        donor.compact(&mut other, &mut budget).unwrap();
        assert_eq!(
            jobs.pop_request(&host, &mut budget, id, &mut requests)
                .unwrap(),
            request(0)
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// A live standalone request list belongs to the queue that allocated it.
#[test]
fn request_links_reject_another_queues_indices() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let leading = ObjectId::new(1);
        let id = ObjectId::new(2);
        let mut make = || {
            let mut jobs = OwnedJobs::new();
            reserve(&mut jobs, &host, &mut budget).unwrap();
            let mut first = Requests::EMPTY;
            let mut second = Requests::EMPTY;
            jobs.push_request(&host, &mut budget, leading, &mut first, request(0))
                .unwrap();
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, id, &mut second, request(1))
                .unwrap();
            (jobs, first, second)
        };
        let (mut donor, mut dropped, mut donor_list) = make();
        let (mut receiver, mut first, mut local) = make();
        donor
            .pop_request(&host, &mut budget, leading, &mut dropped)
            .unwrap();
        let count = donor.capacity();
        assert_eq!(receiver.capacity(), count);
        let lengths = [13, 0, 0, 0, 0, 0, count, 0];
        let mut scratch = vec![GcSlot::default(); 13 + count];
        {
            // Visiting roots alone does not authorize a relocation.
            let mut absent = Gc::new(&mut scratch, lengths, &|| false).unwrap();
            donor_list.gc(&mut absent).unwrap();
            while absent.pop().unwrap().is_some() {}
            assert!(matches!(absent.plan(), Err(Fault::InvalidState)));
        }
        let mut gc = Gc::new(&mut scratch, lengths, &|| false).unwrap();
        donor_list.gc(&mut gc).unwrap();
        // An early request root excludes both an anonymous job space and
        // a peer queue. Neither refusal may consume the correct binding.
        assert!(matches!(
            gc.bind(Space::Job, count),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            receiver.gc_roots(&mut gc),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(local.gc(&mut gc), Err(Fault::InvalidState)));
        let trace = plan(&mut donor, &mut gc);
        assert_eq!(gc.mapped(Space::Job, 1).unwrap(), Some(0));
        assert!(matches!(local.gc(&mut gc), Err(Fault::InvalidState)));
        assert_eq!(budget.used(Resource::Jobs), 3);
        assert_eq!(
            receiver
                .pop_request(&host, &mut budget, id, &mut local)
                .unwrap(),
            request(1)
        );
        trace.compact(&mut gc, &mut budget).unwrap();
        donor_list.gc(&mut gc).unwrap();
        let own = gc.object(id).unwrap();
        donor
            .pop_request(&host, &mut budget, own, &mut donor_list)
            .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 1);
        assert_eq!(
            receiver
                .pop_request(&host, &mut budget, leading, &mut first)
                .unwrap(),
            request(0)
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// The host can clear a stop when borrowing its writable view. Even
/// identical views must not dequeue a job across a terminal stop.
#[test]
fn read_stop_keeps_ready_job() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = OwnedJobs::new();
        let mut ready = Promise::completed(ObjectId::new(1), Ok(()));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(
            &host,
            &mut budget,
            &mut ready,
            handlers(3),
            RealmId::PRIMARY,
        )
        .unwrap();
        let charge = budget.used(Resource::Jobs);
        host.stop_on_read.store(true, Relaxed);
        let result = jobs.pop(&host, &mut budget);
        host.stop_on_read.store(false, Relaxed);
        host.cancel.store(false, Relaxed);
        assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(jobs.ready(), 1);
        assert_eq!(budget.used(Resource::Jobs), charge);
    }
}

/// A readable scratch view can raise a transient stop before commit.
#[test]
fn dormant_realm_staging_keeps_the_readable_stop() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = OwnedJobs::new();
        let (mut promise, pair) = Promise::new(ObjectId::new(1));
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.then(
            &host,
            &mut budget,
            &mut promise,
            handlers(3),
            RealmId::PRIMARY,
        )
        .unwrap();
        assert!(promise.claim(pair));
        let before = budget.used(Resource::MemoryBytes);
        host.stop_on_read.store(true, Relaxed);
        let settled = jobs.prepare_settlement(
            &host,
            &mut budget,
            promise,
            pair,
            Settlement::Fulfilled(Value::Null),
            |_| Ok(RealmId::PRIMARY),
        );
        host.stop_on_read.store(false, Relaxed);
        host.cancel.store(false, Relaxed);
        assert!(matches!(
            settled.and_then(|plan| plan.commit(&host, &mut budget)),
            Err(Fault::Cancelled)
        ));
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(jobs.ready(), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Omitting a request root cannot transfer its rights to the next occupant.
#[test]
fn reclaimed_request_list_cannot_take_a_new_request() {
    use jillclimb_gc::{Gc, GcSlot};
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = OwnedJobs::new();
        let mut stale = Requests::EMPTY;
        let id = ObjectId::new(1);
        reserve(&mut jobs, &host, &mut budget).unwrap();
        jobs.push_request(&host, &mut budget, id, &mut stale, request(0))
            .unwrap();
        let count = jobs.capacity();
        let mut scratch = vec![GcSlot::default(); count];
        let mut gc = Gc::new(&mut scratch, [0, 0, 0, 0, 0, 0, count, 0], &|| false).unwrap();
        plan(&mut jobs, &mut gc)
            .compact(&mut gc, &mut budget)
            .unwrap();
        assert_eq!(budget.used(Resource::Jobs), 0);
        let mut live = Requests::EMPTY;
        jobs.push_request(&host, &mut budget, id, &mut live, request(1))
            .unwrap();
        assert!(matches!(
            jobs.pop_request(&host, &mut budget, id, &mut stale),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Jobs), 1);
        assert_eq!(
            jobs.pop_request(&host, &mut budget, id, &mut live).unwrap(),
            request(1)
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Interrupted compaction must never hand a retained request or its charge
/// to an omitted root, even when both lists name the same generator.
#[test]
fn interrupted_compaction_cannot_publish_partial_rows() {
    use jillclimb_gc::{Gc, GcSlot};
    let mut revoked = false;
    for stop in 0.. {
        let host = Store::default();
        let mut budget = Budget::new(&Policy::default());
        let mut jobs = OwnedJobs::new();
        let mut omitted = Requests::EMPTY;
        let mut kept = Requests::EMPTY;
        let id = ObjectId::new(1);
        for (list, n) in [(&mut omitted, 0), (&mut kept, 1)] {
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.push_request(&host, &mut budget, id, list, request(n))
                .unwrap();
        }

        let count = jobs.capacity();
        let mut slots = vec![GcSlot::default(); 13 + count];
        let polls = AtomicUsize::new(stop + 1);
        let cancel = || polls.fetch_add(1, Relaxed) == stop;
        let mut gc = Gc::new(&mut slots, [13, 0, 0, 0, 0, 0, count, 0], &cancel).unwrap();
        for n in 0..13 {
            gc.object(ObjectId::new(n)).unwrap();
        }
        kept.gc(&mut gc).unwrap();
        let trace = plan(&mut jobs, &mut gc);
        polls.store(0, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        polls.store(stop + 1, Relaxed);
        if result.is_ok() {
            assert!(revoked);
            kept.gc(&mut gc).unwrap();
            assert_eq!(budget.used(Resource::Jobs), 1);
            assert_eq!(
                jobs.pop_request(&host, &mut budget, id, &mut kept).unwrap(),
                request(1)
            );
            assert_eq!(budget.used(Resource::Jobs), 0);
            break;
        }
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(budget.used(Resource::Jobs), 2);
        match jobs.first_request(id, &omitted) {
            Ok(first) => {
                assert!(!revoked);
                assert_eq!(first, Some(request(0)));
                assert_eq!(jobs.first_request(id, &kept).unwrap(), Some(request(1)));
            }
            Err(error) => {
                revoked = true;
                assert!(matches!(error, Fault::InvalidState));
                // Revoked rows cannot reserve a slot or spend dequeue fuel.
                let fuel = budget.used(Resource::Fuel);
                assert!(matches!(
                    reserve(&mut jobs, &host, &mut budget),
                    Err(Fault::InvalidState)
                ));
                assert!(matches!(
                    jobs.pop_request(&host, &mut budget, id, &mut kept),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(budget.used(Resource::Fuel), fuel);
                assert!(matches!(jobs.gc_len(), Err(Fault::InvalidState)));
                assert_eq!(budget.used(Resource::Jobs), 2);
            }
        }
    }
}

/// A revoked queue cannot ask for fuel to publish a lost capture.
#[test]
fn partially_moved_capture_does_not_spend_publication_fuel() {
    use jillclimb_gc::{Gc, GcSlot};

    for stop in 0.. {
        let host = Store::default();
        let mut budget = Budget::new(&Policy::default());
        let mut jobs = OwnedJobs::new();
        let mut promise = Promise::completed(ObjectId::new(1), Ok(()));
        {
            let mut capture = jobs.capture().unwrap();
            let queue = capture.jobs();
            for handler in 3..5 {
                reserve(queue, &host, &mut budget).unwrap();
                queue
                    .then(
                        &host,
                        &mut budget,
                        &mut promise,
                        handlers(handler),
                        RealmId::PRIMARY,
                    )
                    .unwrap();
            }
        }
        assert!(jobs.needs_source());
        let count = jobs.capacity();
        let mut slots = vec![GcSlot::default(); 13 + count];
        let polls = AtomicUsize::new(stop + 1);
        let cancel = || polls.fetch_add(1, Relaxed) == stop;
        let mut gc = Gc::new(&mut slots, [13, 0, 0, 0, 0, 0, count, 0], &cancel).unwrap();
        let trace = plan(&mut jobs, &mut gc);
        polls.store(0, Relaxed);
        assert!(matches!(
            trace.compact(&mut gc, &mut budget),
            Err(Fault::Cancelled)
        ));
        if jobs.gc_len().is_ok() {
            continue;
        }
        let fuel = budget.used(Resource::Fuel);
        assert!(matches!(
            poll(jobs.publish(&host, &mut budget, None)),
            Poll::Ready(Err(Fault::InvalidState))
        ));
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::Jobs), 2);
        assert_eq!(jobs.ready(), 0);
        break;
    }
}

fn ready_reaction<const SOURCE: u8>(
    host: &Service<(), SOURCE>,
    policy: &Policy,
    handler: u32,
) -> Ready<SOURCE> {
    let mut budget = Budget::new(policy);
    let mut jobs = OwnedJobs::new();
    let mut owner = jillclimb_jobs::QueueOwner::EMPTY;
    reserve(&mut jobs, host, &mut budget).unwrap();
    let (mut promise, pair) = Promise::new(ObjectId::new(1));
    promise
        .edit_with(&(), &mut owner)
        .then(
            &mut jobs,
            host,
            &mut budget,
            handlers(handler),
            RealmId::PRIMARY,
        )
        .unwrap();
    assert!(promise.claim(pair));
    jobs.prepare_settlement(
        host,
        &mut budget,
        promise,
        pair,
        Settlement::Fulfilled(Value::Null),
        |_| Ok(RealmId::PRIMARY),
    )
    .unwrap()
    .commit_to(&(), host, &mut budget, promise.edit_with(&(), &mut owner))
    .unwrap();
    let prepared = jobs.select().unwrap().unwrap().dispatch().unwrap();
    (jobs, budget, owner, prepared)
}

/// A compaction invalidates a prepared head even when no slot number changes.
#[test]
fn issued_selection_expires_on_compaction() {
    use jillclimb_gc::{Gc, GcSlot};
    let host = Store::default();
    let (mut jobs, mut budget, mut owner, receipt) = ready_reaction(&host, &Policy::default(), 3);
    let head = jobs.peek().unwrap();
    let count = jobs.capacity();
    let mut slots = vec![GcSlot::default(); 13 + count];
    let mut gc = Gc::new(&mut slots, [13, 0, 0, 0, 0, 0, count, 0], &|| false).unwrap();
    for n in 0..13 {
        gc.object(ObjectId::new(n)).unwrap();
    }
    plan(&mut jobs, &mut gc)
        .compact(&mut gc, &mut budget)
        .unwrap();
    owner.gc(&mut gc).unwrap();
    assert_eq!(jobs.peek().unwrap(), head);
    let current = jobs.select().unwrap().unwrap().dispatch().unwrap();
    assert!(matches!(
        jobs.dispatch(&(), &owner, &host, &mut budget, receipt),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Jobs), 1);
    jobs.dispatch(&(), &owner, &host, &mut budget, current)
        .unwrap();
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// A finished job rewrite and an unfinished heap rewrite are incompatible.
#[test]
fn issued_selection_requires_matching_layout() {
    use jillclimb_gc::{Gc, GcSlot};
    let host = Store::default();
    let (mut jobs, mut budget, owner, _) = ready_reaction(&host, &Policy::default(), 3);
    let before = jobs.peek().unwrap();
    let count = jobs.capacity();
    let mut slots = vec![GcSlot::default(); 13 + count];
    let mut gc = Gc::new(&mut slots, [13, 0, 0, 0, 0, 0, count, 0], &|| false).unwrap();
    plan(&mut jobs, &mut gc)
        .compact(&mut gc, &mut budget)
        .unwrap();
    assert_ne!(jobs.peek().unwrap(), before);
    assert!(matches!(
        owner.check_storage(&jobs, &budget),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Jobs), 1);
}

/// Equal first registrations from independent issuers cannot read,
/// extend or settle each other's dormant list.
#[test]
fn dormant_registration_keeps_its_permanent_issuer() {
    let left = Service::<(), 1>::default();
    let right = Service::<(), 2>::default();
    let realm = RealmId::PRIMARY;
    let id = ObjectId::new(1);
    let (mut saved, pair) = Promise::new(id);
    {
        let mut budget = Budget::new(&Policy::default());
        let mut jobs = OwnedJobs::new();
        reserve(&mut jobs, &left, &mut budget).unwrap();
        jobs.then(&left, &mut budget, &mut saved, handlers(2), realm)
            .unwrap();
        assert_eq!(saved.dormant(&jobs).count().unwrap(), 1);
    }
    let mut budget = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    let (mut local, _) = Promise::new(id);
    reserve(&mut jobs, &right, &mut budget).unwrap();
    jobs.then(&right, &mut budget, &mut local, handlers(3), realm)
        .unwrap();
    assert_ne!(saved, local);
    assert!(matches!(
        saved.dormant(&jobs).count(),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        saved.dormant(&jobs).read(),
        Err(Fault::InvalidState)
    ));
    reserve(&mut jobs, &right, &mut budget).unwrap();
    assert!(matches!(
        jobs.then(&right, &mut budget, &mut saved, handlers(4), realm),
        Err(Fault::InvalidState)
    ));
    let outcome = Settlement::Fulfilled(Value::Null);
    assert!(saved.claim(pair));
    assert!(matches!(
        jobs.prepare_settlement(&right, &mut budget, saved, pair, outcome, |_| panic!(
            "foreign callback"
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(jobs.ready(), 0);
    assert_eq!(budget.used(Resource::Jobs), 0);
    assert_eq!(local.dormant(&jobs).count().unwrap(), 1);
    assert!(local.claim(pair));
    jobs.prepare_settlement(&right, &mut budget, local, pair, outcome, |_| Ok(realm))
        .unwrap()
        .commit(&right, &mut budget)
        .unwrap();
    let Some(Job::Reaction { reactions, .. }) = jobs.pop(&right, &mut budget).unwrap() else {
        panic!("missing local job")
    };
    assert_eq!(reactions, handlers(3));
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// Handler presence must never consume a coordinate, including at the
/// endpoints, before or after moving the dormant head into the ready FIFO.
#[test]
fn compact_handlers_preserve_presence() {
    let host = Store::default();
    let realm = RealmId::PRIMARY;
    let id = ObjectId::new(1);
    for fulfilled in [None, Some(ObjectId::new(0))] {
        for rejected in [None, Some(ObjectId::new(u32::MAX))] {
            let reactions = Reactions::Then {
                fulfilled,
                rejected,
                capability: CALLBACKS,
            };
            let mut jobs = OwnedJobs::new();
            let mut budget = Budget::new(&Policy::default());
            let (mut promise, pair) = Promise::new(id);
            reserve(&mut jobs, &host, &mut budget).unwrap();
            jobs.then(&host, &mut budget, &mut promise, reactions, realm)
                .unwrap();
            assert_eq!(
                promise.dormant(&jobs).read().unwrap(),
                Some(jillclimb_jobs::Dormant::Reaction {
                    promise: id,
                    reactions
                })
            );
            assert!(promise.claim(pair));
            jobs.prepare_settlement(
                &host,
                &mut budget,
                promise,
                pair,
                Settlement::Fulfilled(Value::Null),
                |_| Ok(realm),
            )
            .unwrap()
            .commit(&host, &mut budget)
            .unwrap();
            assert_eq!(
                jobs.pop(&host, &mut budget).unwrap(),
                Some(Job::Reaction {
                    promise: id,
                    reactions,
                    realm,
                    source: None
                })
            );
            assert_eq!(budget.used(Resource::Jobs), 0);
        }
    }
}
