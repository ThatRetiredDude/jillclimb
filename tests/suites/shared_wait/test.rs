//! Shared waiter-list ordering, cancellation and stale identity controls.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};
use jillclimb_shared_wait::{
    Admission, Agent, Delivery,
    Reason::{Notify, Timeout},
    WaitBlock, WaitQueue, WaitSlot,
};

#[derive(Default)]
struct Runner(AtomicBool);

impl Cancellation for Runner {
    fn is_cancelled(&self) -> bool {
        self.0.load(SeqCst)
    }
}

struct Registration {
    owner: usize,
    key: usize,
    token: NonZeroU32,
    selected: Option<(u32, Delivery)>,
}

fn token(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn run<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(result) => return result,
            Poll::Pending => thread::yield_now(),
        }
    }
}

/// Paying for the queue scan alone cannot publish a registration. The
/// task parks before taking the monitor and cancellation leaves no waiter.
#[test]
fn monitor_attempt_requires_credit() {
    let host = Runner::default();
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(3));
    let mut budget = Budget::new(&policy);
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut grant = None;
    budget.start_execution();
    let place = || Ok(block.at(0..8).unwrap());
    let mut task = pin!(agent.register(&host, &mut budget, place, 0, token(1), &mut grant));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert!(!agent.occupied());
    host.0.store(true, SeqCst);
    assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
    assert!(!agent.occupied());
}

/// A duplicate backing address or a recycled queue slot cannot inherit
/// registrations. Mixed widths at the same byte use one FIFO list.
#[test]
fn block_identity_and_slot_reuse() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots: [WaitSlot; 3] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut grant = None;
    let peer = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut other = None;
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let duplicate = WaitBlock::new(&queue, &words).unwrap();
    for range in [1..5, 4..12, 8..12, 0..0, 2..4] {
        assert!(block.at(range).is_none());
    }
    let double = || Ok(block.at(0..8).unwrap());
    let low = || Ok(block.at(0..4).unwrap());
    let high = || Ok(block.at(4..8).unwrap());
    let same_address = || Ok(duplicate.at(0..8).unwrap());
    assert_eq!(
        run(agent.register(&host, &mut budget, low, 0, token(1), &mut grant)),
        Ok(Admission::Granted(()))
    );
    let Admission::Granted(sleeper) = run(peer.sleep(&host, &mut budget, double, 0)).unwrap()
    else {
        panic!("expected a sleeping agent")
    };
    assert_eq!(
        run(peer.register(&host, &mut budget, double, 0, token(1), &mut other)),
        Ok(Admission::Granted(()))
    );
    assert_eq!(
        run(agent.register(&host, &mut budget, low, 0, token(2), &mut grant)),
        Ok(Admission::Full)
    );
    assert_eq!(
        run(agent
            .for_heap(grant)
            .unwrap()
            .notify(&host, &mut budget, high, 3))
        .unwrap()
        .count,
        0
    );
    assert_eq!(
        run(agent
            .for_heap(grant)
            .unwrap()
            .notify(&host, &mut budget, same_address, 3))
        .unwrap()
        .count,
        0
    );
    let batch = run(agent
        .for_heap(grant)
        .unwrap()
        .notify(&host, &mut budget, double, 2))
    .unwrap();
    assert_eq!((batch.count, batch.local()), (2, 1));
    assert!(sleeper.signal().notified());
    assert_eq!(run(sleeper.finish(&host, &mut budget)).unwrap(), Notify);
    assert_eq!(
        run(agent.next(&host, &mut budget, Delivery::Local)).unwrap(),
        Some(token(1))
    );
    assert!(
        run(peer.next(&host, &mut budget, Delivery::Remote))
            .unwrap()
            .is_none()
    );
    assert!(run(agent.remove(&host, &mut budget, low, token(1), Notify, grant.unwrap())).unwrap());
    assert_eq!(
        run(agent.register(&host, &mut budget, low, 0, token(1), &mut grant)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        run(agent.register(&host, &mut budget, low, 0, token(2), &mut grant)),
        Ok(Admission::Granted(()))
    );
    let batch = run(agent
        .for_heap(grant)
        .unwrap()
        .notify(&host, &mut budget, low, 1))
    .unwrap();
    assert_eq!((batch.count, batch.local()), (1, 0));
    assert_eq!(
        run(peer.next(&host, &mut budget, Delivery::Remote)).unwrap(),
        Some(token(1))
    );
    assert_eq!(
        run(peer.remove(&host, &mut budget, high, token(1), Notify, other.unwrap())),
        Err(Fault::InvalidState)
    );
    assert!(run(peer.selected(&host, &mut budget, token(1))).unwrap());
    drop(agent);
    assert_eq!(
        run(peer
            .for_heap(other)
            .unwrap()
            .notify(&host, &mut budget, low, 3))
        .unwrap()
        .count,
        0
    );
    assert!(run(peer.remove(&host, &mut budget, low, token(1), Notify, other.unwrap())).unwrap());
    assert!(!peer.occupied());
}

/// A notify racing an async timeout has exactly one winner. A selected
/// waiter survives until delivery on its original agent.
#[test]
fn timeout_races_notify() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Runner::default();
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let words = [AtomicU64::new(0)];
        let block = WaitBlock::new(&queue, &words).unwrap();
        let place = || Ok(block.at(0..4).unwrap());
        let mut budget = Budget::new(&policy);
        let a = Agent::join(&host, &mut budget, &queue).unwrap();
        let mut grant = None;
        let mut other = Budget::new(&policy);
        let b = Agent::join(&host, &mut other, &queue).unwrap();
        let sync = Barrier::new(2);
        thread::scope(|scope| {
            let remote = scope.spawn(|| {
                let mut count = 0;
                for _ in 1..=256 {
                    sync.wait();
                    count += run(b
                        .for_heap(None)
                        .unwrap()
                        .notify(&host, &mut other, place, 1))
                    .unwrap()
                    .count;
                    sync.wait();
                }
                count
            });
            let mut timed_out = 0;
            for n in 1..=256 {
                assert_eq!(
                    run(a.register(&host, &mut budget, place, 0, token(n), &mut grant)),
                    Ok(Admission::Granted(()))
                );
                sync.wait();
                if run(a.remove(&host, &mut budget, place, token(n), Timeout, grant.unwrap()))
                    .unwrap()
                {
                    timed_out += 1;
                } else {
                    assert_eq!(
                        run(a.next(&host, &mut budget, Delivery::Remote)).unwrap(),
                        Some(token(n))
                    );
                    assert!(
                        run(a.remove(&host, &mut budget, place, token(n), Notify, grant.unwrap()))
                            .unwrap()
                    );
                }
                sync.wait();
                assert!(!a.occupied());
            }
            assert_eq!(remote.join().unwrap() + timed_out, 256);
        });
    }
}

/// Foreign queues, changed values, cancelled and exhausted attempts
/// cannot publish or inherit any waiter.
#[test]
fn failed_admission_and_drop() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let other = WaitQueue::new(&mut []);
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut grant = None;
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let foreign = WaitBlock::new(&other, &words).unwrap();
    let own = || Ok(block.at(0..4).unwrap());
    let wrong = || Ok(foreign.at(0..4).unwrap());
    assert_eq!(
        run(agent.register(&host, &mut budget, wrong, 0, token(1), &mut grant)),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        run(agent
            .for_heap(grant)
            .unwrap()
            .notify(&host, &mut budget, wrong, 1)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(agent.sleep(&host, &mut budget, wrong, 0)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        run(agent.register(&host, &mut budget, own, 123, token(1), &mut grant)),
        Ok(Admission::NotEqual)
    );
    assert!(matches!(
        run(agent.sleep(&host, &mut budget, own, 123)),
        Ok(Admission::NotEqual)
    ));
    let Admission::Granted(asleep) = run(agent.sleep(&host, &mut budget, own, 0)).unwrap() else {
        panic!("expected a sleeping agent")
    };
    assert!(agent.occupied());
    drop(asleep);
    assert!(!agent.occupied());
    // Identical block numbers and offsets in two clusters cannot authorize
    // removing a live registration. A rejected attempt releases the monitor.
    assert_eq!(
        run(agent.register(&host, &mut budget, own, 0, token(1), &mut grant)),
        Ok(Admission::Granted(()))
    );
    assert_eq!(
        run(agent.remove(&host, &mut budget, wrong, token(1), Timeout, grant.unwrap())),
        Err(Fault::InvalidState)
    );
    assert!(agent.occupied());
    assert!(run(agent.remove(&host, &mut budget, own, token(1), Timeout, grant.unwrap())).unwrap());
    let mut limits = Policy::permissive();
    limits.set(Resource::Fuel, Limit::Finite(3));
    let mut limited = Budget::new(&limits);
    let peer = Agent::join(&host, &mut limited, &queue).unwrap();
    assert_eq!(
        run(peer.register(&host, &mut limited, own, 0, token(1), &mut None)),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    let cancel = || {
        host.0.store(true, SeqCst);
        own()
    };
    assert_eq!(
        run(agent.register(&host, &mut budget, cancel, 0, token(2), &mut grant)),
        Err(Fault::Cancelled)
    );
    assert!(!agent.occupied());
}

/// If a concurrent notify follows a store, the witness must see the store
/// or be woken. A notification cannot pass between the witness and append.
#[test]
fn no_lost_wake_after_witness() {
    for policy in [Policy::default(), Policy::permissive()] {
        let runner = Runner::default();
        let words = [AtomicU64::new(0)];
        let mut slots = [WaitSlot::default()];
        let q = WaitQueue::new(&mut slots);
        let block = WaitBlock::new(&q, &words).unwrap();
        let high = || Ok(block.at(4..8).unwrap());
        let mut budget = Budget::new(&policy);
        let a = Agent::join(&runner, &mut budget, &q).unwrap();
        let mut grant = None;
        let mut remote = Budget::new(&policy);
        let b = Agent::join(&runner, &mut remote, &q).unwrap();
        thread::scope(|scope| {
            // Rendezvous channels let a failed assertion disconnect its peer.
            let (start, round) = std::sync::mpsc::sync_channel::<u32>(0);
            let (finish, count) = std::sync::mpsc::sync_channel(0);
            let word = &words[0];
            let host = &runner;
            scope.spawn(move || {
                for i in round {
                    if i % 2 == 0 {
                        thread::yield_now();
                    }
                    word.store(u64::from(i) << 32, SeqCst);
                    let batch =
                        run(b.for_heap(None).unwrap().notify(host, &mut remote, high, 1)).unwrap();
                    finish.send(batch.count).unwrap();
                }
            });
            for i in 1..=1024 {
                word.store(0, SeqCst);
                start.send(i).unwrap();
                if i % 2 == 1 {
                    thread::yield_now();
                }
                let queued = match run(a.register(host, &mut budget, high, 0, token(i), &mut grant))
                    .unwrap()
                {
                    Admission::Granted(()) => true,
                    Admission::NotEqual => false,
                    Admission::Full => panic!("unexpected pending registration"),
                };
                assert_eq!(count.recv().unwrap(), u32::from(queued));
                if queued {
                    assert!(run(a.selected(host, &mut budget, token(i))).unwrap());
                    assert!(
                        run(a.remove(host, &mut budget, high, token(i), Notify, grant.unwrap()))
                            .unwrap()
                    );
                }
            }
        });
    }
}

/// Queue slot reuse must preserve registration order, notify batch order,
/// local versus remote routing and independent block and byte positions.
#[test]
fn model_fifo_batches() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let words = [AtomicU64::new(0)];
    let mut slots: [WaitSlot; 7] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let owners = [0; 3].map(|_| Agent::join(&host, &mut budget, &queue).unwrap());
    let blocks = [0; 2].map(|_| WaitBlock::new(&queue, &words).unwrap());
    let place = |key: usize, wide: bool| {
        let start = key % 2 * 4;
        let len = if wide && start == 0 { 8 } else { 4 };
        Ok(blocks[key / 2].at(start..start + len).unwrap())
    };
    let mut issued = [None; 3];
    let mut pool = Vec::new();
    let mut seed = 0x1b56_d23a_u32;
    let mut roll = |n| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        usize::try_from(seed).unwrap() % n
    };
    for step in 1..=8192 {
        let owner = roll(3);
        let key = roll(4);
        let wide = roll(2) != 0;
        let fresh = || place(key, wide);
        let agent = &owners[owner];
        match roll(5) {
            0 | 1 => {
                let result = run(agent.register(
                    &host,
                    &mut budget,
                    fresh,
                    0,
                    token(step),
                    &mut issued[owner],
                ));
                if pool.len() == 7 {
                    assert_eq!(result, Ok(Admission::Full));
                } else {
                    assert_eq!(result, Ok(Admission::Granted(())));
                    pool.push(Registration {
                        owner,
                        key,
                        token: token(step),
                        selected: None,
                    });
                }
            }
            2 => {
                let limit = u32::try_from(roll(5)).unwrap();
                let batch = run(agent.for_heap(issued[owner]).unwrap().notify(
                    &host,
                    &mut budget,
                    fresh,
                    limit,
                ))
                .unwrap();
                let mut count = 0;
                let mut local = 0;
                for entry in &mut pool {
                    if entry.key == key && entry.selected.is_none() && count < limit {
                        count += 1;
                        let delivery = if entry.owner == owner {
                            local += 1;
                            Delivery::Local
                        } else {
                            Delivery::Remote
                        };
                        entry.selected = Some((step, delivery));
                    }
                }
                assert_eq!((batch.count, batch.local()), (count, local));
            }
            3 if !pool.is_empty() => {
                let index = roll(pool.len());
                let entry = &pool[index];
                let ok = run(owners[entry.owner].remove(
                    &host,
                    &mut budget,
                    || place(entry.key, wide),
                    entry.token,
                    Timeout,
                    issued[entry.owner].unwrap(),
                ))
                .unwrap();
                assert_eq!(ok, entry.selected.is_none());
                if ok {
                    pool.remove(index);
                }
            }
            _ => {
                for delivery in [Delivery::Local, Delivery::Remote] {
                    let next = run(agent.next(&host, &mut budget, delivery)).unwrap();
                    let mut first = None;
                    for (index, entry) in pool.iter().enumerate() {
                        if let Some((when, kind)) = entry.selected
                            && kind == delivery
                            && entry.owner == owner
                            && first.is_none_or(|(earlier, _)| when < earlier)
                        {
                            first = Some((when, index));
                        }
                    }
                    if let Some((_, index)) = first {
                        let entry = pool.remove(index);
                        assert_eq!(next, Some(entry.token));
                        assert!(
                            run(agent.remove(
                                &host,
                                &mut budget,
                                || place(entry.key, wide),
                                entry.token,
                                Notify,
                                issued[owner].unwrap()
                            ))
                            .unwrap()
                        );
                    } else {
                        assert_eq!(next, None);
                    }
                }
            }
        }
        for (index, owner) in owners.iter().enumerate() {
            assert_eq!(
                owner.occupied(),
                pool.iter().any(|entry| entry.owner == index)
            );
        }
    }
}

/// Concurrent notifications may divide the FIFO only into whole
/// prefixes, including when the two agents view different widths.
#[test]
fn concurrent_notifications_claim_whole_prefixes() {
    let runner = Runner::default();
    let words = [AtomicU64::new(0)];
    let mut slots: [WaitSlot; 6] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let block = WaitBlock::new(&queue, &words).unwrap();
    let wide = || Ok(block.at(0..8).unwrap());
    let narrow = || Ok(block.at(0..4).unwrap());
    let mut budget = Budget::new(&Policy::default());
    let a = Agent::join(&runner, &mut budget, &queue).unwrap();
    let mut grant = None;
    let mut remote = Budget::new(&Policy::default());
    let b = Agent::join(&runner, &mut remote, &queue).unwrap();
    thread::scope(|scope| {
        let host = &runner;
        let (start, round) = std::sync::mpsc::sync_channel::<u32>(0);
        let (finish, count) = std::sync::mpsc::sync_channel(0);
        scope.spawn(move || {
            for i in round {
                if i % 2 == 0 {
                    thread::yield_now();
                }
                let batch = run(b
                    .for_heap(None)
                    .unwrap()
                    .notify(host, &mut remote, narrow, 3))
                .unwrap();
                assert_eq!(batch.local(), 0);
                finish.send(batch.count).unwrap();
            }
        });
        for i in 0..514 {
            let first = i * 6 + 1;
            for j in 0..6 {
                let place = if j % 2 == 0 { wide() } else { narrow() }.unwrap();
                assert_eq!(
                    run(a.register(
                        host,
                        &mut budget,
                        || Ok(place),
                        0,
                        token(first + j),
                        &mut grant
                    )),
                    Ok(Admission::Granted(()))
                );
            }
            let mut notify_here = || {
                let batch = run(a
                    .for_heap(grant)
                    .unwrap()
                    .notify(host, &mut budget, wide, 3))
                .unwrap();
                assert_eq!((batch.local(), batch.count), (3, 3));
            };
            // Round zero orders local first and round one orders remote
            // first. Neither order is required in the 512 racing rounds.
            if i == 0 {
                notify_here();
            }
            start.send(i).unwrap();
            if i > 1 {
                if i % 2 == 1 {
                    thread::yield_now();
                }
                notify_here();
            }
            assert_eq!(count.recv().unwrap(), 3);
            if i == 1 {
                notify_here();
            }
            let mut take = |delivery| {
                let mut selected = [0; 3];
                for item in &mut selected {
                    let current = run(a.next(host, &mut budget, delivery)).unwrap().unwrap();
                    *item = current.get() - first;
                    assert!(
                        run(a.remove(host, &mut budget, narrow, current, Notify, grant.unwrap()))
                            .unwrap()
                    );
                }
                assert!(run(a.next(host, &mut budget, delivery)).unwrap().is_none());
                selected
            };
            let local = take(Delivery::Local);
            let remote = take(Delivery::Remote);
            let local_first = match i {
                0 => true,
                1 => false,
                _ => local[0] == 0,
            };
            let ordered = if local_first {
                [local, remote]
            } else {
                [remote, local]
            };
            assert_eq!(ordered, [[0, 1, 2], [3, 4, 5]]);
            assert!(!a.occupied());
        }
    });
}

/// Grants follow the charged block across moves. Neither header reuse nor
/// attaching an uncharged queue can silently retarget a host grant.
#[test]
fn grant_rejects_replacement_and_changed_queue() {
    use std::convert::Infallible;

    use jillclimb_policy::Capability;
    use jillclimb_shared_memory::{Grant, SharedBlocks, SharedId, SharedMemory};
    use jillclimb_typed_array::Buffer;

    static FIRST: SharedBlocks = SharedBlocks::new();
    static SECOND: SharedBlocks = SharedBlocks::new();

    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let shape = Buffer::shared(8, None).unwrap();
    let key = SharedId::new(0);
    let mut words = [AtomicU64::new(0)];
    let mut original = SharedMemory::new(&FIRST, &mut words, 8, None).unwrap();
    let (grant, before) = Grant::bind::<Infallible>(key, &original, shape).unwrap();
    let denied = |memory: &SharedMemory<'_>| {
        assert!(matches!(
            grant.resolve::<Infallible>(Some(memory)),
            Err(Fault::MissingCapability(Capability::SharedMemory))
        ));
    };
    let mut other = [AtomicU64::new(0)];
    let mut spare = [AtomicU64::new(0)];
    for mut replacement in [
        SharedMemory::new(&SECOND, &mut other, 8, None).unwrap(),
        SharedMemory::new(&FIRST, &mut spare, 8, None).unwrap(),
    ] {
        std::mem::swap(&mut original, &mut replacement);
        denied(&original);
        grant.resolve::<Infallible>(Some(&replacement)).unwrap();
        std::mem::swap(&mut original, &mut replacement);
    }
    original = original.with_waiters(&queue).unwrap();
    denied(&original);
    let (renewed, after) = Grant::bind::<Infallible>(key, &original, shape).unwrap();
    assert_eq!(after - before, WaitQueue::bytes(1).unwrap());
    renewed.resolve::<Infallible>(Some(&original)).unwrap();
}

/// A forgotten synchronous wait cannot outlive its owning agent or
/// consume the sole queue slot after the executing host stops.
#[test]
fn abandoned_sleep_is_reclaimed_with_its_agent() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let place = || Ok(block.at(0..8).unwrap());
    let peer = Agent::join(&host, &mut budget, &queue).unwrap();
    for retire_first in [false, true] {
        let owner = Agent::join(&host, &mut budget, &queue).unwrap();
        let Admission::Granted(sleep) = run(owner.sleep(&host, &mut budget, place, 0)).unwrap()
        else {
            panic!("expected a sleeping agent")
        };
        if retire_first {
            owner.retire();
            assert_eq!(
                run(peer
                    .for_heap(None)
                    .unwrap()
                    .notify(&host, &mut budget, place, 1))
                .unwrap()
                .count,
                1
            );
            assert!(sleep.signal().notified());
        }
        std::mem::forget(sleep);
        host.0.store(true, SeqCst);
        drop(owner);
        host.0.store(false, SeqCst);
        assert_eq!(
            run(peer
                .for_heap(None)
                .unwrap()
                .notify(&host, &mut budget, place, 1))
            .unwrap()
            .count,
            0
        );
        let Admission::Granted(sleep) = run(peer.sleep(&host, &mut budget, place, 0)).unwrap()
        else {
            panic!("expected a sleeping agent")
        };
        drop(sleep);
    }
}

/// Reinitializing the same slots cannot reissue an enrollment or a selected batch.
#[test]
fn recycled_queue_rejects_the_previous_selection() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots: [WaitSlot; 1] = Default::default();
    let words = [AtomicU64::new(0)];
    let mut previous = None;
    for _ in 0..2 {
        let queue = WaitQueue::new(&mut slots);
        let agent = Agent::join(&host, &mut budget, &queue).unwrap();
        let mut grant = None;
        let block = WaitBlock::new(&queue, &words).unwrap();
        let place = || Ok(block.at(0..8).unwrap());
        assert_eq!(
            run(agent.register(&host, &mut budget, place, 0, token(1), &mut grant)),
            Ok(Admission::Granted(()))
        );
        let batch = run(agent
            .for_heap(grant)
            .unwrap()
            .notify(&host, &mut budget, place, 1))
        .unwrap();
        let current = Delivery::Selected(batch.deliveries().unwrap());
        if let Some((owner, stale)) = previous {
            let fuel = budget.used(Resource::Fuel);
            assert_eq!(
                run(agent.next(&host, &mut budget, stale)),
                Err(Fault::InvalidState)
            );
            assert_eq!(budget.used(Resource::Fuel), fuel);
            assert_ne!(agent.enrollment(), owner);
        }
        assert_eq!(
            run(agent.next(&host, &mut budget, current)),
            Ok(Some(token(1)))
        );
        assert!(
            run(agent.remove(&host, &mut budget, place, token(1), Notify, grant.unwrap())).unwrap()
        );
        previous = Some((agent.enrollment(), current));
    }
}

/// Direct removal cannot skip a selected waiter and strand its batch.
#[test]
fn notifications_consume_the_selected_prefix() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots: [WaitSlot; 2] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut grant = None;
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let low = || Ok(block.at(0..4).unwrap());
    for n in [1, 2] {
        assert_eq!(
            run(agent.register(&host, &mut budget, low, 0, token(n), &mut grant)),
            Ok(Admission::Granted(()))
        );
    }
    let batch = run(agent
        .for_heap(grant)
        .unwrap()
        .notify(&host, &mut budget, low, 2))
    .unwrap()
    .deliveries()
    .unwrap();
    let skipped = run(agent.remove(&host, &mut budget, low, token(2), Notify, grant.unwrap()));
    let first = run(agent.next(&host, &mut budget, Delivery::Selected(batch)));
    assert_eq!(
        (skipped, first),
        (Err(Fault::InvalidState), Ok(Some(token(1))))
    );
    assert!(run(agent.remove(&host, &mut budget, low, token(1), Notify, grant.unwrap())).unwrap());
    assert!(run(agent.remove(&host, &mut budget, low, token(2), Notify, grant.unwrap())).unwrap());
    assert!(!agent.occupied());
}

/// Remote delivery follows notification order even when registrations ran
/// in the opposite order. Local delivery remains independent.
#[test]
fn removal_observes_both_delivery_queues() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots: [WaitSlot; 3] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let owner = Agent::join(&host, &mut budget, &queue).unwrap();
    let mut grant = None;
    let peer = Agent::join(&host, &mut budget, &queue).unwrap();
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let low = || Ok(block.at(0..4).unwrap());
    let high = || Ok(block.at(4..8).unwrap());
    assert_eq!(
        run(owner.register(&host, &mut budget, low, 0, token(1), &mut grant)),
        Ok(Admission::Granted(()))
    );
    assert_eq!(
        run(owner.register(&host, &mut budget, high, 0, token(2), &mut grant)),
        Ok(Admission::Granted(()))
    );
    assert_eq!(
        run(owner.register(&host, &mut budget, low, 0, token(3), &mut grant)),
        Ok(Admission::Granted(()))
    );
    run(peer
        .for_heap(None)
        .unwrap()
        .notify(&host, &mut budget, high, 1))
    .unwrap();
    run(peer
        .for_heap(None)
        .unwrap()
        .notify(&host, &mut budget, low, 1))
    .unwrap();
    run(owner
        .for_heap(grant)
        .unwrap()
        .notify(&host, &mut budget, low, 1))
    .unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert_eq!(
        run(owner.remove(&host, &mut budget, low, token(1), Notify, grant.unwrap())),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel) - fuel, owner.capacity() + 1);
    assert!(run(owner.remove(&host, &mut budget, low, token(3), Notify, grant.unwrap())).unwrap());
    assert!(run(owner.remove(&host, &mut budget, high, token(2), Notify, grant.unwrap())).unwrap());
    assert!(run(owner.remove(&host, &mut budget, low, token(1), Notify, grant.unwrap())).unwrap());
    assert!(!owner.occupied());
}

/// Only the first successful registration claims asynchronous tokens.
/// Racing or abandoned admissions must not issue a second removal right.
#[test]
fn registration_has_one_owner() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots: [WaitSlot; 2] = Default::default();
    let queue = WaitQueue::new(&mut slots);
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let peer = Agent::join(&host, &mut budget, &queue).unwrap();
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let place = || Ok(block.at(0..4).unwrap());
    let mut first = None;
    let mut second = None;
    assert_eq!(
        run(agent.register(&host, &mut budget, place, 1, token(1), &mut second)),
        Ok(Admission::NotEqual)
    );
    assert!(second.is_none());
    let competing = || {
        let mut budget = Budget::new(&Policy::default());
        let mut owner = None;
        assert_eq!(
            run(agent.register(&host, &mut budget, place, 0, token(1), &mut owner)),
            Err(Fault::InvalidState)
        );
        assert!(owner.is_none());
        assert_eq!(budget.used(Resource::Fuel), 0);
        place()
    };
    assert_eq!(
        run(agent.register(&host, &mut budget, competing, 0, token(1), &mut first)),
        Ok(Admission::Granted(()))
    );
    assert_eq!(
        run(agent.register(&host, &mut budget, place, 0, token(2), &mut second)),
        Err(Fault::InvalidState)
    );
    assert!(second.is_none());
    // A full queue cannot bind the peer's first registration or consume
    // its token. Dropping the sleeper lets the same request succeed.
    let Admission::Granted(sleep) = run(peer.sleep(&host, &mut budget, place, 0)).unwrap() else {
        panic!("expected a sleeping agent")
    };
    assert_eq!(
        run(peer.register(&host, &mut budget, place, 0, token(1), &mut second)),
        Ok(Admission::Full)
    );
    assert!(second.is_none());
    drop(sleep);
    assert_eq!(
        run(peer.register(&host, &mut budget, place, 0, token(1), &mut second)),
        Ok(Admission::Granted(()))
    );
    let fuel = budget.used(Resource::Fuel);
    assert_eq!(
        run(agent.remove(
            &host,
            &mut budget,
            place,
            token(1),
            Timeout,
            second.unwrap()
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(
        run(agent.remove(&host, &mut budget, place, token(1), Timeout, first.unwrap())).unwrap()
    );
    assert!(!agent.occupied());
    assert!(peer.occupied());
}

/// A second payer cannot remove the FIFO head or invalidate a selected batch.
#[test]
fn selection_keeps_the_enrolling_budget() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut foreign = Budget::new(&Policy::permissive());
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let owner = Agent::join(&host, &mut budget, &queue).unwrap();
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let place = || Ok(block.at(0..4).unwrap());
    let mut grant = None;
    assert_eq!(
        run(owner.register(&host, &mut budget, place, 0, token(1), &mut grant)),
        Ok(Admission::Granted(()))
    );
    let participant = owner.for_heap(grant).unwrap();
    assert!(matches!(
        run(participant.notify(&host, &mut foreign, place, 1)),
        Err(Fault::InvalidState)
    ));
    let batch = run(participant.notify(&host, &mut budget, place, 1)).unwrap();
    let delivery = Delivery::Selected(batch.deliveries().unwrap());
    assert_eq!(
        run(owner.selected(&host, &mut foreign, token(1))),
        Err(Fault::InvalidState)
    );
    let removed = run(owner.remove(&host, &mut foreign, place, token(1), Notify, grant.unwrap()));
    assert_eq!(
        run(owner.next(&host, &mut budget, delivery)),
        Ok(Some(token(1)))
    );
    assert_eq!(removed, Err(Fault::InvalidState));
    assert_eq!(foreign.used(Resource::Fuel), 0);
    assert!(
        run(owner.remove(&host, &mut budget, place, token(1), Notify, grant.unwrap())).unwrap()
    );
}

/// A failed host loan must latch a concurrent stop before retry can claim a slot.
#[test]
fn refused_wait_place_latches_cancellation() {
    let host = Runner::default();
    let mut budget = Budget::new(&Policy::default());
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let words = [AtomicU64::new(0)];
    let block = WaitBlock::new(&queue, &words).unwrap();
    let agent = Agent::join(&host, &mut budget, &queue).unwrap();
    let place = || Ok(block.at(0..4).unwrap());
    let mut grant = None;
    let revoked = || {
        host.0.store(true, SeqCst);
        Err(Fault::MissingCapability(
            jillclimb_policy::Capability::SharedMemory,
        ))
    };
    let first = run(agent.register(&host, &mut budget, revoked, 0, token(1), &mut grant));
    host.0.store(false, SeqCst);
    let spent = budget.used(Resource::Fuel);
    let retry = run(agent.register(&host, &mut budget, place, 0, token(1), &mut grant));
    assert_eq!(retry, Err(Fault::Cancelled));
    assert_eq!(first, Err(Fault::Cancelled));
    assert!(grant.is_none());
    assert!(!agent.occupied());
    assert_eq!(budget.used(Resource::Fuel), spent);
}
