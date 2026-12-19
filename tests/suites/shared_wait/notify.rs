//! Shared notification delivery through the host-facing cursor.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::AtomicU64;

use jillclimb_atomics::{Address, Array};
use jillclimb_atomics_wait::{Context, Notify, Outcome, Ready};
use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_bootstrap::initialize;
use jillclimb_buffers::{Buffers, SharedBlocks, SharedId, SharedMemory};
use jillclimb_call::CallStep;
use jillclimb_heap::{BufferAlias, ObjectKind};
use jillclimb_host::run;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_shared_probe::Probe;
use jillclimb_shared_wait::{Agent, WaitQueue, WaitSlot};
use jillclimb_typed_array::Buffer;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

const SHARED: Option<SharedId> = Some(SharedId::new(0));
static BLOCKS: SharedBlocks = SharedBlocks::new();

fn realm<'a>(
    host: &Probe<'a>,
    queue: &WaitQueue<'_>,
    index: usize,
    binding: Option<SharedId>,
    deliver: impl FnOnce(&mut Context<'_, Probe<'a>>, Address),
) {
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = run(initialize(host, &mut budget)).unwrap();
    let mut buffers = Buffers::new();
    let shape = Buffer::shared(8, None).unwrap();
    let prepared = run(buffers.prepare(host, &mut budget, shape)).unwrap();
    let buffer = run(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let ObjectKind::ArrayBuffer(id) = heap.kind(buffer).unwrap() else {
        unreachable!()
    };
    if let Some(key) = binding {
        run(buffers.bind(host, &mut budget, id, key)).unwrap();
    }
    let view = BufferAlias::Elements {
        element: ElementType::Int32,
        byte_offset: 0,
        length: None,
    };
    let array = run(heap.create_buffer_alias(host, &mut budget, &buffers, buffer, view, None))
        .unwrap()
        .unwrap();
    let agent = Agent::join(host, &mut budget, queue).unwrap();
    let mut views = Views {
        host,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut buffers,
        integers: &mut BigInts::new(),
    };
    let address = Array::wait(&mut views, Value::Object(array))
        .unwrap()
        .at(index)
        .unwrap()
        .address(&mut views)
        .unwrap();
    let mut cx = Context {
        host,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &buffers,
        agent: Some(&agent),
    };
    deliver(&mut cx, address);
}

fn selected<'a>(
    host: &Probe<'a>,
    queue: &WaitQueue<'_>,
    index: usize,
    deliver: impl FnOnce(&mut Context<'_, Probe<'a>>, Notify, Address),
) {
    realm(host, queue, index, SHARED, |cx, address| {
        run(Outcome::equal(address, 0, f64::INFINITY).publish(cx)).unwrap();
        let selected = run(Notify::select(cx, address, 1)).unwrap();
        deliver(cx, selected, address);
    });
}

/// A local batch cannot consume a peer's notification on another word.
#[test]
fn selected_deliveries_stay_on_their_heap() {
    let mut slots = [WaitSlot::default(), WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Probe::new(&block, &block);
    selected(&host, &queue, 0, |owner, first, address| {
        selected(&host, &queue, 1, |peer, second, peer_address| {
            let fuel = peer.budget.used(Resource::Fuel);
            assert!(matches!(run(first.advance(peer)), Err(Fault::InvalidState)));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);

            // Matching balances never let the original waiter spend a peer's job.
            let jobs = peer.budget.used(Resource::Jobs);
            let mut mixed = Context {
                host: owner.host,
                budget: peer.budget,
                heap: owner.heap,
                buffers: owner.buffers,
                agent: owner.agent,
            };
            assert!(matches!(
                run(first.advance(&mut mixed)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            assert_eq!(peer.budget.used(Resource::Jobs), jobs);
            assert!(matches!(
                run(second.advance(peer)),
                Ok(CallStep::Call { .. })
            ));

            // Selecting with another enrollment from the same queue
            // must leave the Promise eligible for local delivery.
            run(Outcome::equal(peer_address, 0, f64::INFINITY).publish(peer)).unwrap();
            let fuel = peer.budget.used(Resource::Fuel);
            let mut mixed = Context {
                host: peer.host,
                budget: peer.budget,
                heap: peer.heap,
                buffers: peer.buffers,
                agent: owner.agent,
            };
            assert!(matches!(
                run(Notify::select(&mut mixed, peer_address, 1)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            let selected = run(Notify::select(peer, peer_address, 1)).unwrap();
            assert!(matches!(
                run(selected.advance(peer)),
                Ok(CallStep::Call { .. })
            ));
        });
        assert!(matches!(
            run(first.advance(owner)),
            Ok(CallStep::Call { .. })
        ));

        // Replaying a copied selection cannot drain a later batch or
        // consume the second delivery without the updated cursor.
        for _ in 0..2 {
            run(Outcome::equal(address, 0, f64::INFINITY).publish(owner)).unwrap();
        }
        let later = run(Notify::select(owner, address, 2)).unwrap();
        assert!(matches!(
            run(first.advance(owner)),
            Err(Fault::InvalidState)
        ));
        let CallStep::Call { resume, .. } = run(later.advance(owner)).unwrap() else {
            unreachable!()
        };
        assert!(matches!(
            run(later.advance(owner)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            run(first.advance(owner)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            run(resume.advance(owner)),
            Ok(CallStep::Call { .. })
        ));
    });
}

/// An unenrolled heap cannot strand another heap's local notification.
#[test]
fn first_registration_binds_both_owners() {
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Probe::new(&block, &block);
    realm(&host, &queue, 0, SHARED, |empty, address| {
        realm(&host, &queue, 0, SHARED, |owner, local| {
            let agent = owner.agent.unwrap();
            let stale = owner.heap.wait_participant(owner.budget, agent).unwrap();
            run(Outcome::equal(local, 0, f64::INFINITY).publish(owner)).unwrap();
            let mut mixed = Context {
                host: empty.host,
                budget: empty.budget,
                heap: empty.heap,
                buffers: empty.buffers,
                agent: Some(agent),
            };
            let fuel = mixed.budget.used(Resource::Fuel);
            assert!(matches!(
                run(Notify::select(&mut mixed, address, 1)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(mixed.budget.used(Resource::Fuel), fuel);

            // A participant can outlive its heap's first registration.
            // Revalidate that first-use precondition after acquisition.
            let buffer = address
                .buffer(empty.host, empty.heap, empty.buffers)
                .unwrap();
            let ObjectKind::ArrayBuffer(id) = empty.heap.kind(buffer).unwrap() else {
                unreachable!()
            };
            let fresh = || empty.buffers.wait_place(empty.host, id, 0..4);
            assert!(matches!(
                run(stale.notify(empty.host, owner.budget, fresh, 1)),
                Err(Fault::InvalidState)
            ));
            let selected = run(Notify::select(owner, local, 1)).unwrap();
            assert!(matches!(
                run(selected.advance(owner)),
                Ok(CallStep::Call { .. })
            ));

            // The sending heap cannot turn a remote token into one of
            // its own Promise slots by substituting the receiving agent.
            run(Outcome::equal(local, 0, f64::INFINITY).publish(owner)).unwrap();
            let sent = run(Notify::select(empty, address, 1)).unwrap();
            assert!(matches!(
                run(sent.advance(empty)),
                Ok(CallStep::Complete(_))
            ));
            let fuel = empty.budget.used(Resource::Fuel);
            assert!(matches!(
                run(Ready::remote(
                    empty.host,
                    empty.budget,
                    Some(empty.heap),
                    empty.buffers,
                    agent
                )),
                Err(Fault::InvalidState)
            ));
            assert_eq!(empty.budget.used(Resource::Fuel), fuel);
            assert!(matches!(
                run(Ready::remote(
                    owner.host,
                    owner.budget,
                    Some(owner.heap),
                    owner.buffers,
                    agent
                )),
                Ok(Some(_))
            ));
        });
    });
}

/// A stale isolated cursor cannot wake a later waiter on the same word.
#[test]
fn isolated_deliveries_stop_at_the_selected_promise() {
    let mut slots = [];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap();
    let host = Probe::new(&block, &block);
    realm(&host, &queue, 0, None, |cx, address| {
        for _ in 0..3 {
            run(Outcome::equal(address, 0, f64::INFINITY).publish(cx)).unwrap();
        }
        let mut cursor = run(Notify::select(cx, address, 2)).unwrap();
        for _ in 0..2 {
            let CallStep::Call { resume, .. } = run(cursor.advance(cx)).unwrap() else {
                unreachable!()
            };
            let fuel = cx.budget.used(Resource::Fuel);
            assert!(matches!(run(cursor.advance(cx)), Err(Fault::InvalidState)));
            assert_eq!(cx.budget.used(Resource::Fuel), fuel);
            cursor = resume;
        }
        assert!(matches!(run(cursor.advance(cx)), Ok(CallStep::Complete(_))));
        let last = run(Notify::select(cx, address, 1)).unwrap();
        assert!(matches!(run(last.advance(cx)), Ok(CallStep::Call { .. })));
    });
}

/// A peer's unused enrollment cannot capture the first Promise of this heap.
#[test]
fn first_registration_uses_the_joining_account() {
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Probe::new(&block, &block);
    realm(&host, &queue, 0, SHARED, |owner, address| {
        realm(&host, &queue, 0, SHARED, |peer, _| {
            let fuel = owner.budget.used(Resource::Fuel);
            let jobs = owner.budget.used(Resource::Jobs);
            assert!(matches!(
                run(Ready::remote(
                    owner.host,
                    owner.budget,
                    None,
                    owner.buffers,
                    peer.agent.unwrap()
                )),
                Err(Fault::InvalidState)
            ));
            let mut mixed = Context {
                host: owner.host,
                budget: owner.budget,
                heap: owner.heap,
                buffers: owner.buffers,
                agent: peer.agent,
            };
            assert!(matches!(
                run(Outcome::equal(address, 0, f64::INFINITY).publish(&mut mixed)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(owner.budget.used(Resource::Fuel), fuel);
            assert_eq!(owner.budget.used(Resource::Jobs), jobs);
            assert!(!peer.agent.unwrap().occupied());
        });
        run(Outcome::equal(address, 0, f64::INFINITY).publish(owner)).unwrap();
        let selected = run(Notify::select(owner, address, 1)).unwrap();
        assert!(matches!(
            run(selected.advance(owner)),
            Ok(CallStep::Call { .. })
        ));
        assert!(!owner.agent.unwrap().occupied());
    });
}
