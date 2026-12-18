//! Embedder-facing Wasm invariants, independent of the core spec suite.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_wasm_host::{Local, run, wat};
use willclimb::{
    Error, Extern, HostError, Limit, Limits, Policy, Reference, Resource, Store, Trap, Value, parse,
};

const ADD: &str = include_str!("example_cases/add.wat");

const CALL: &str = include_str!("example_cases/call.wat");

fn poll<F>(task: Pin<&mut F>) -> Poll<F::Output>
where
    F: Future + Send,
{
    task.poll(&mut Context::from_waker(Waker::noop()))
}

fn fund<F>(host: &Local, task: F) -> F::Output
where
    F: Future + Send,
{
    let mut task = pin!(task);
    loop {
        match poll(task.as_mut()) {
            Poll::Ready(value) => return value,
            Poll::Pending => {
                let ticket = host.pump.request().unwrap();
                ticket.grant(ticket.request().minimum).unwrap();
            }
        }
    }
}

/// Splitting the header and instructions doesn't change the validated image.
/// Even empty pieces cost work, but framing needs no extra module storage.
#[test]
fn parse_borrowed_parts() {
    let host = Local::default();
    let bytes = wat(ADD);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut store = Store::new(&host, policy);
    let mut plain = Limits::default();
    let original = fund(&host, store.parse(&bytes, &mut plain))
        .unwrap()
        .unwrap();
    let mut parts: Vec<_> = bytes.chunks(1).collect();
    parts.push(&[]);
    let mut split = Limits::default();
    let copy = fund(&host, store.parse_parts(&parts, &mut split))
        .unwrap()
        .unwrap();
    assert_eq!(copy.view().bytes, original.view().bytes);
    assert_eq!(split.bytes, plain.bytes);
    assert_eq!(plain.work - split.work, parts.len());

    let mut tiny = Limits {
        work: 1,
        ..Limits::default()
    };
    let rejected = fund(&host, store.parse_parts(&[&[], &[]], &mut tiny)).unwrap();
    assert_eq!(rejected.err(), Some(willclimb::ParseError::Limit));
}

/// The source can go away. Two stores borrow one immutable module and keep
/// independent credit and global values while one is parked.
#[test]
fn compile_once_run_twice() {
    let host = Local::default();
    let module = parse(&host, &wat(ADD), Limits::default()).unwrap();
    let mut first = Store::new(&host, Policy::default());
    let a = run(first.instantiate(&module, |_, _, _| None)).unwrap();
    let second_host = Local::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut second = Store::new(&second_host, policy);
    let b = fund(&second_host, second.instantiate(&module, |_, _, _| None)).unwrap();
    let add = second.export(b, "add").unwrap();
    let args = [Value::I32(20), Value::I32(22)];
    {
        let mut task = pin!(second.invoke(add, &args));
        assert!(poll(task.as_mut()).is_pending());
        let ticket = second_host.pump.request().unwrap();
        assert_eq!(ticket.request().resource, Resource::Fuel);
        let f = first.export(a, "add").unwrap();
        assert_eq!(run(first.invoke(f, &args)).unwrap(), [Value::I32(42)]);
        assert_eq!(run(first.invoke(f, &args)).unwrap(), [Value::I32(42)]);
        ticket.grant(ticket.request().maximum).unwrap();
        thread::scope(|s| {
            s.spawn(move || {
                assert_eq!(run(task).unwrap(), [Value::I32(42)]);
            })
            .join()
            .unwrap()
        });
    }
    assert_eq!(
        first.global(first.export(a, "count").unwrap()),
        Ok(Value::I32(2))
    );
    assert_eq!(
        second.global(second.export(b, "count").unwrap()),
        Ok(Value::I32(1))
    );
    assert!(first.spent() > second.spent());
    assert_eq!(
        second.policy().limit(Resource::Fuel),
        Limit::Finite(usize::MAX)
    );
}

/// A storage grant after an imported function returns must preserve that
/// effect and all live operands. Partial grants invalidate older tickets.
#[test]
fn fund_every_transition() {
    let host = Local::default();
    let module = parse(&host, &wat(CALL), Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut store = Store::new(&host, policy);
    let instance = fund(
        &host,
        store.instantiate(&module, |_, ns, name| {
            (ns == "app" && name == "echo").then_some(Extern::Host(1))
        }),
    )
    .unwrap();
    let entry = store.export(instance, "run").unwrap();
    let before = store.live();
    let mut paused_after_call = false;
    {
        let mut task = pin!(store.invoke(entry, &[]));
        loop {
            if let Poll::Ready(out) = poll(task.as_mut()) {
                assert_eq!(out.unwrap(), [Value::I32(42)]);
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            if request.resource == Resource::MemoryBytes
                && host.calls.load(SeqCst) == 1
                && request.minimum.get() > 1
            {
                paused_after_call = true;
                ticket.grant(NonZeroUsize::MIN).unwrap();
                assert!(ticket.grant(NonZeroUsize::MIN).is_err());
                assert!(poll(task.as_mut()).is_pending());
                let ticket = host.pump.request().unwrap();
                ticket.grant(ticket.request().minimum).unwrap();
            } else {
                ticket.grant(request.minimum).unwrap();
            }
        }
    }
    assert!(paused_after_call);
    assert_eq!(host.calls.load(SeqCst), 1);
    assert!(store.live() >= before + 65_536);
    assert!(host.pump.request().is_none());
}

/// Cancellation and dropping a parked task withdraw the ticket and retire
/// a potentially half-initialized store. A new store starts with fresh credit.
#[test]
fn interrupt() {
    let host = Local::default();
    let module = parse(&host, &wat(ADD), Limits::default()).unwrap();
    for cancel in [false, true] {
        let mut policy = Policy::default();
        policy.set(Resource::MemoryBytes, Limit::Finite(0));
        let mut store = Store::new(&host, policy);
        let ticket = {
            let mut task = pin!(store.instantiate(&module, |_, _, _| None));
            assert!(poll(task.as_mut()).is_pending());
            let ticket = host.pump.request().unwrap();
            if cancel {
                host.cancelled.store(true, SeqCst);
                host.pump.wake();
                assert_eq!(poll(task), Poll::Ready(Err(Error::Cancelled)));
                host.cancelled.store(false, SeqCst);
            }
            ticket
        };
        assert!(host.pump.request().is_none());
        assert!(ticket.grant(ticket.request().minimum).is_err());
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)),
            Err(Error::InvalidState)
        );
    }
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
}

/// Invalid arguments and traps do not retire a store. Effects preceding a
/// trap remain observable when the host next calls the instance.
#[test]
fn trap_and_call_again() {
    let host = Local::default();
    let source = wat(include_str!("example_cases/trap_and_call_again.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let write = store.export(instance, "write").unwrap();
    let read = store.export(instance, "read").unwrap();
    assert_eq!(run(store.invoke(write, &[])), Err(Error::Argument));
    assert_eq!(
        run(store.invoke(write, &[Value::F32(0)])),
        Err(Error::Argument)
    );
    assert_eq!(run(store.invoke(read, &[])).unwrap(), [Value::I32(0)]);
    assert_eq!(
        run(store.invoke(write, &[Value::I32(9)])),
        Err(Error::Trap(Trap::Unreachable))
    );
    assert_eq!(run(store.invoke(read, &[])).unwrap(), [Value::I32(9)]);
}

/// An absent service prevents linking, and binding to a denied service
/// returns a host fault distinct from a guest trap.
#[test]
fn denied_import() {
    let host = Local::default();
    let module = parse(&host, &wat(CALL), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
    let instance = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(0)))).unwrap();
    let entry = store.export(instance, "run").unwrap();
    assert_eq!(
        run(store.invoke(entry, &[])),
        Err(Error::Host(HostError::Denied))
    );
    assert_eq!(host.calls.load(SeqCst), 0);
}

/// A suspended host future can be resumed elsewhere. Cancellation on return
/// cannot undo an external effect and must prevent further guest execution.
#[test]
fn host_suspension() {
    let host = Local::default();
    let module = parse(&host, &wat(CALL), Limits::default()).unwrap();
    for cancel in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(2)))).unwrap();
        let entry = store.export(instance, "run").unwrap();
        let before = host.calls.load(SeqCst);
        let mut task = pin!(store.invoke(entry, &[]));
        assert!(poll(task.as_mut()).is_pending());
        assert_eq!(host.calls.load(SeqCst), before + 1);
        assert!(host.pump.request().is_none());
        host.cancelled.store(cancel, SeqCst);
        thread::scope(|s| {
            s.spawn(move || {
                let result = run(task);
                if cancel {
                    assert_eq!(result, Err(Error::Cancelled))
                } else {
                    assert_eq!(result.unwrap(), [Value::I32(42)])
                }
            })
            .join()
            .unwrap()
        });
        assert_eq!(host.calls.load(SeqCst), before + 1);
    }
}

/// Overlapping memory.copy survives fuel refills in either direction.
/// Invalid ranges trap before writing or charging for the requested bytes.
#[test]
fn overlapping_memory_copy() {
    let host = Local::default();
    let bytes = wat(include_str!("example_cases/overlapping_memory_copy.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut store = Store::new(&host, policy);
    let instance = fund(&host, store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.export(instance, "mem").unwrap();
    let entry = store.export(instance, "copy").unwrap();
    let copy = |store: &mut Store<'_, Local>, args: [i64; 3]| {
        let before = store.spent();
        let args = args.map(Value::I64);
        let result = fund(&host, store.invoke(entry, &args)).map(|_| ());
        (result, store.spent() - before)
    };

    // Warm the stack before comparing per-call fuel.
    let end = i64::try_from(store.memory(memory).unwrap().len()).unwrap();
    copy(&mut store, [end, end, 0]).0.unwrap();
    let (empty, base) = copy(&mut store, [0, end, 0]);
    empty.unwrap();
    for (dst, src, expected) in [(2, 0, b"ababcd"), (0, 2, b"abcdcd")] {
        assert_eq!(copy(&mut store, [dst, src, 4]), (Ok(()), base + 4));
        assert_eq!(&store.memory(memory).unwrap()[..expected.len()], expected);
    }

    let original = store.memory(memory).unwrap().to_vec();
    let (error, cost) = copy(&mut store, [end + 1, 0, 0]);
    assert_eq!(error, Err(Error::Trap(Trap::MemoryBounds)));
    // In memory64, -1 denotes the largest unsigned address or length.
    for args in [[0, -1, 0], [end - 1, 0, 2], [0, end - 1, 2], [1, 0, -1]] {
        assert_eq!(copy(&mut store, args), (error, cost));
        assert_eq!(store.memory(memory).unwrap(), original);
    }
}

/// Host denial of physical storage for memory.grow is visible to the guest
/// as -1 and releases the reservation. Smaller growth can still succeed.
#[test]
fn failed_growth() {
    let host = Local {
        capacity_bytes: 65_536,
        ..Local::default()
    };
    let bytes = wat(include_str!("example_cases/failed_growth.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let grow = store.export(instance, "grow").unwrap();
    let memory = store.export(instance, "mem").unwrap();
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(0)])).unwrap(),
        [Value::I64(0)]
    );
    let live = store.live();
    for n in [2, i64::MAX, -1, 1_i64 << 47] {
        assert_eq!(
            run(store.invoke(grow, &[Value::I64(n)])).unwrap(),
            [Value::I64(-1)]
        );
        assert_eq!(store.live(), live);
        assert!(store.memory(memory).unwrap().is_empty());
    }
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(1)])).unwrap(),
        [Value::I64(0)]
    );
    assert_eq!(store.live(), live + 65_536);
    assert_eq!(store.memory(memory).unwrap().len(), 65_536);
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(-1)])).unwrap(),
        [Value::I64(-1)]
    );
}

/// Limits on instances and frames stay hard bounds,
/// independent of CPU and allocation credit.
#[test]
fn hard_limits() {
    let host = Local::default();
    let bytes = wat(CALL);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for resource in [Resource::Modules, Resource::Frames] {
        for bound in [0, 1, usize::MAX] {
            let mut policy = Policy::default();
            policy.set(resource, Limit::Finite(bound));
            let before = host.calls.load(SeqCst);
            let mut store = Store::new(&host, policy);
            let result = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(1))));
            let result = result.and_then(|instance| {
                let entry = store.export(instance, "run").unwrap();
                run(store.invoke(entry, &[])).map(<[Value]>::to_vec)
            });
            if bound == 0 {
                let error = if resource == Resource::Frames {
                    Error::Exhaustion
                } else {
                    Error::Limit(resource)
                };
                assert_eq!(result, Err(error));
                assert_eq!(host.calls.load(SeqCst), before);
            } else {
                assert_eq!(result.unwrap(), [Value::I32(42)]);
                assert_eq!(host.calls.load(SeqCst), before + 1);
            }
        }
    }
}

/// Wrong export kinds, bad reference handles and wrongly typed host results
/// are embedder argument errors. None of them retires the store.
#[test]
fn host_type_checks() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("example_cases/host_type_checks.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(1)))).unwrap();
    let function = store.export(instance, "echo").unwrap();
    let global = store.export(instance, "g").unwrap();
    assert_eq!(run(store.invoke(global, &[])), Err(Error::Argument));
    assert_eq!(store.memory(global), Err(Error::Argument));
    assert_eq!(store.global(function), Err(Error::Argument));
    assert_eq!(
        run(store.invoke(function, &[Value::Ref(Reference::Null)])),
        Err(Error::Argument)
    );
    assert_eq!(
        run(store.invoke(function, &[Value::I32(4)])),
        Err(Error::Argument)
    );
    assert_eq!(host.calls.load(SeqCst), 1);
    let make = store.export(instance, "struct").unwrap();
    let [Value::Ref(Reference::Struct(id))] = run(store.invoke(make, &[])).unwrap() else {
        panic!("unexpected result")
    };
    let id = *id;
    let accept = store.export(instance, "accept").unwrap();
    for invalid in [
        Reference::Array(id),
        Reference::I31(u32::MAX),
        Reference::Func(usize::MAX),
        Reference::InternalExtern(usize::MAX),
        Reference::Struct(usize::MAX),
        Reference::Exn(usize::MAX),
    ] {
        assert_eq!(
            run(store.invoke(accept, &[Value::Ref(invalid)])),
            Err(Error::Argument)
        );
    }
    assert_eq!(
        run(store.invoke(accept, &[Value::Ref(Reference::Struct(id))])),
        Ok([].as_slice())
    );
    let null = store.export(instance, "null").unwrap();
    assert_eq!(run(store.invoke(null, &[])), Err(Error::Trap(Trap::Null)));
}

/// A storage grant interrupted during memory.grow cannot turn cancellation
/// into a guest-visible allocation failure.
#[test]
fn cancel_during_growth() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("example_cases/cancel_during_growth.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(8192));
    let mut store = Store::new(&host, policy);
    let id = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let grow = store.export(id, "grow").unwrap();
    let mut task = pin!(store.invoke(grow, &[]));
    assert!(poll(task.as_mut()).is_pending());
    assert_eq!(
        host.pump.request().unwrap().request().resource,
        Resource::MemoryBytes
    );
    host.cancelled.store(true, SeqCst);
    host.pump.wake();
    assert_eq!(poll(task.as_mut()), Poll::Ready(Err(Error::Cancelled)));
}

/// With one grant per unmet charge, memory growth after resume never
/// re-enters the imported service or asks the adapter to repeat its work.
#[test]
fn stepped_credit() {
    use willclimb::Step;

    let host = Local::default();
    let module = parse(&host, &wat(CALL), Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut store = Store::new(&host, policy);
    let i = fund(
        &host,
        store.instantiate(&module, |_, _, _| Some(Extern::Host(1))),
    )
    .unwrap();
    let f = store.export(i, "run").unwrap();
    assert!(matches!(
        fund(&host, store.begin_invoke(f, &[])),
        Ok(Step::Call { key: 1, .. })
    ));
    assert_eq!(store.values().unwrap(), [Value::I32(41)]);
    assert_eq!(
        fund(&host, store.resume(Ok(&[Value::I32(41)]))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap(), [Value::I32(42)]);
    assert_eq!(host.calls.load(SeqCst), 0);
}

/// Dense switch dispatch must expose the same labels, per-op fuel requests
/// and stack growth as separate blocks with the equivalent explicit type.
#[test]
fn consecutive_blocks() {
    let dispatch = |source: &str| {
        let bytes = wat(source);
        let host = Local::default();
        let module = parse(&host, &bytes, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(0));
        policy.set(Resource::MemoryBytes, Limit::Finite(0));
        let mut store = Store::new(&host, policy);
        let instance = fund(&host, store.instantiate(&module, |_, _, _| None)).unwrap();
        let f = store.export(instance, "dispatch").unwrap();
        let mut grants = Vec::new();
        for (selector, result) in [(0, 20), (1, 21), (2, 22), (-1, 22)] {
            let args = [Value::I32(selector)];
            let mut task = pin!(store.invoke(f, &args));
            loop {
                if let Poll::Ready(values) = poll(task.as_mut()) {
                    assert_eq!(values.unwrap(), [Value::I32(result)]);
                    break;
                }
                let ticket = host.pump.request().unwrap();
                grants.push(ticket.request());
                ticket.grant(ticket.request().minimum).unwrap();
            }
        }
        let spent = store.spent();

        // Capacity is now warm. Cancel partway through opening the labels.
        let mut task = pin!(store.invoke(f, &[Value::I32(0)]));
        for _ in 0..8 {
            assert!(poll(task.as_mut()).is_pending());
            let ticket = host.pump.request().unwrap();
            assert_eq!(ticket.request().resource, Resource::Fuel);
            ticket.grant(ticket.request().minimum).unwrap();
        }
        assert!(poll(task.as_mut()).is_pending());
        host.cancelled.store(true, SeqCst);
        host.pump.wake();
        assert_eq!(poll(task), Poll::Ready(Err(Error::Cancelled)));
        (spent, grants)
    };
    assert_eq!(
        dispatch(include_str!("example_cases/empty_block.wat")),
        dispatch(include_str!("example_cases/typed_block.wat"))
    );
}
