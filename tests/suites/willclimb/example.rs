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
    EqRef, Error, HostError, Limit, Limits, Policy, Reference, Resource, Store, Trap, Value, parse,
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
                ticket.grant_minimum().unwrap();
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
    assert_eq!(
        copy.checked_image(&host).unwrap().view().bytes,
        original.checked_image(&host).unwrap().view().bytes,
    );
    assert_eq!(split.bytes, plain.bytes);
    assert_eq!(plain.work - split.work, parts.len());

    let mut tiny = Limits {
        work: 1,
        ..Limits::default()
    };
    // Empty pieces cost verification work even when storage is unlimited.
    let rejected = fund(&host, store.parse_parts(&[&[], &[]], &mut tiny));
    assert_eq!(rejected.err(), Some(Error::Limit(Resource::VerifyWork)));
    assert_eq!(tiny.work, 0);

    // Reading the source length leaves no work either, but storage fails first.
    let mut no_storage = Limits {
        work: bytes.len(),
        bytes: 0,
    };
    let rejected = fund(&host, store.parse(&bytes, &mut no_storage));
    assert_eq!(rejected.err(), Some(Error::Limit(Resource::MemoryBytes)));
    assert_eq!(no_storage.work, 0);
    let retry = fund(&host, store.parse_parts(&parts, &mut split))
        .unwrap()
        .unwrap();
    assert_eq!(retry.checked_image(&host).unwrap().view().bytes, bytes);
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
    let add = second.entry(b, "add").unwrap();
    let args = [Value::I32(20), Value::I32(22)];
    {
        let mut task = pin!(second.invoke(add, &args));
        assert!(poll(task.as_mut()).is_pending());
        let ticket = second_host.pump.request().unwrap();
        assert_eq!(ticket.request().resource(), Resource::Fuel);
        let f = first.entry(a, "add").unwrap();
        assert_eq!(run(first.invoke(f, &args)).unwrap().raw(), [Value::I32(42)]);
        assert_eq!(run(first.invoke(f, &args)).unwrap().raw(), [Value::I32(42)]);
        ticket.grant_maximum().unwrap();
        thread::scope(|s| {
            s.spawn(move || {
                assert_eq!(run(task).unwrap().raw(), [Value::I32(42)]);
            })
            .join()
            .unwrap()
        });
    }
    assert_eq!(
        first.global(first.global_entry(a, "count").unwrap()),
        Ok(Value::I32(2))
    );
    assert_eq!(
        second.global(second.global_entry(b, "count").unwrap()),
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
        store.instantiate(&module, |s, ns, name| {
            s.grant_host((ns == "app" && name == "echo").then_some(1)?)
        }),
    )
    .unwrap();
    let entry = store.entry(instance, "run").unwrap();
    let before = store.live();
    let mut paused_after_call = false;
    {
        let mut task = pin!(store.invoke(entry, &[]));
        loop {
            if let Poll::Ready(out) = poll(task.as_mut()) {
                assert_eq!(out.unwrap().raw(), [Value::I32(42)]);
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            if request.resource() == Resource::MemoryBytes
                && host.calls.load(SeqCst) == 1
                && request.minimum().get() > 1
            {
                paused_after_call = true;
                host.pump
                    .request()
                    .unwrap()
                    .grant(NonZeroUsize::MIN)
                    .unwrap();
                assert!(ticket.grant(NonZeroUsize::MIN).is_err());
                assert!(poll(task.as_mut()).is_pending());
                let ticket = host.pump.request().unwrap();
                ticket.grant_minimum().unwrap();
            } else {
                ticket.grant(request.minimum()).unwrap();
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
        assert!(ticket.grant_minimum().is_err());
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
    let write = store.entry(instance, "write").unwrap();
    let read = store.entry(instance, "read").unwrap();
    // Neither arity nor type rejection is a new entry. Only an accepted
    // invocation may replace the host's result view.
    assert_eq!(run(store.invoke(read, &[])).unwrap().raw(), [Value::I32(0)]);
    assert_eq!(run(store.invoke(write, &[])), Err(Error::Argument));
    assert_eq!(store.value(0), Ok(Value::I32(0)));
    assert_eq!(
        run(store.invoke(write, &[Value::F32(0)])),
        Err(Error::Argument)
    );
    assert_eq!(store.value(0), Ok(Value::I32(0)));
    assert_eq!(run(store.invoke(read, &[])).unwrap().raw(), [Value::I32(0)]);
    assert_eq!(
        run(store.invoke(write, &[Value::I32(9)])),
        Err(Error::Trap(Trap::Unreachable))
    );
    assert_eq!(run(store.invoke(read, &[])).unwrap().raw(), [Value::I32(9)]);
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
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(0))).unwrap();
    let entry = store.entry(instance, "run").unwrap();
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
        let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(2))).unwrap();
        let entry = store.entry(instance, "run").unwrap();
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
                    assert_eq!(result.unwrap().raw(), [Value::I32(42)])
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
    let memory = store.memory_entry(instance, "mem").unwrap();
    let entry = store.entry(instance, "copy").unwrap();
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
    let grow = store.entry(instance, "grow").unwrap();
    let memory = store.memory_entry(instance, "mem").unwrap();
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(0)])).unwrap().raw(),
        [Value::I64(0)]
    );
    let live = store.live();
    for n in [2, i64::MAX, -1, 1_i64 << 47] {
        assert_eq!(
            run(store.invoke(grow, &[Value::I64(n)])).unwrap().raw(),
            [Value::I64(-1)]
        );
        assert_eq!(store.live(), live);
        assert!(store.memory(memory).unwrap().is_empty());
    }
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(1)])).unwrap().raw(),
        [Value::I64(0)]
    );
    assert_eq!(store.live(), live + 65_536);
    assert_eq!(store.memory(memory).unwrap().len(), 65_536);
    assert_eq!(
        run(store.invoke(grow, &[Value::I64(-1)])).unwrap().raw(),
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
            let result = run(store.instantiate(&module, |s, _, _| s.grant_host(1)));
            let result = result.and_then(|instance| {
                let entry = store.entry(instance, "run").unwrap();
                run(store.invoke(entry, &[])).map(|v| v.iter().collect::<Vec<_>>())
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
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let function = store.export(instance, "echo").unwrap();
    let global = store.export(instance, "g").unwrap();
    assert_eq!(global.func(), None);
    assert_eq!(global.memory(), None);
    assert_eq!(function.global(), None);
    let function = store.entry(instance, "echo").unwrap();
    assert_eq!(
        run(store.invoke(function, &[Value::Ref(willclimb::HostRef::NULL)])),
        Err(Error::Argument)
    );
    assert_eq!(
        run(store.invoke(function, &[Value::I32(4)])),
        Err(Error::Argument)
    );
    assert_eq!(host.calls.load(SeqCst), 1);
    let make = store.entry(instance, "struct").unwrap();
    let object = run(store.invoke(make, &[])).unwrap().get(0).unwrap();
    assert!(matches!(
        object.reference().unwrap().raw(),
        Reference::Eq(EqRef::Struct(_))
    ));
    let accept = store.entry(instance, "accept").unwrap();
    for invalid in [
        function.value(),
        Value::Ref(willclimb::HostRef::external(0)),
    ] {
        assert_eq!(run(store.invoke(accept, &[invalid])), Err(Error::Argument));
        assert_eq!(store.value(0), Ok(object));
    }
    assert!(
        run(store.invoke(accept, &[object]))
            .unwrap()
            .raw()
            .is_empty()
    );
    let null = store.entry(instance, "null").unwrap();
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
    let grow = store.entry(id, "grow").unwrap();
    let mut task = pin!(store.invoke(grow, &[]));
    assert!(poll(task.as_mut()).is_pending());
    assert_eq!(
        host.pump.request().unwrap().request().resource(),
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
    let i = fund(&host, store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let f = store.entry(i, "run").unwrap();
    let Step::Call(call) = fund(&host, store.begin_invoke(f, &[])).unwrap() else {
        panic!("expected host call")
    };
    assert_eq!(call.key(), 1);
    assert_eq!(store.arguments(&call).unwrap().raw(), [Value::I32(41)]);
    assert_eq!(
        fund(
            &host,
            store
                .reply_to(call.suspension())
                .unwrap()
                .resume(Ok(&[Value::I32(41)]))
        ),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42)]);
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
        let f = store.entry(instance, "dispatch").unwrap();
        let mut grants = Vec::new();
        for (selector, result) in [(0, 20), (1, 21), (2, 22), (-1, 22)] {
            let args = [Value::I32(selector)];
            let mut task = pin!(store.invoke(f, &args));
            loop {
                if let Poll::Ready(values) = poll(task.as_mut()) {
                    assert_eq!(values.unwrap().raw(), [Value::I32(result)]);
                    break;
                }
                let ticket = host.pump.request().unwrap();
                grants.push(ticket.request());
                ticket.grant_minimum().unwrap();
            }
        }
        let spent = store.spent();

        // Capacity is now warm. Cancel partway through opening the labels.
        let mut task = pin!(store.invoke(f, &[Value::I32(0)]));
        for _ in 0..8 {
            assert!(poll(task.as_mut()).is_pending());
            let ticket = host.pump.request().unwrap();
            assert_eq!(ticket.request().resource(), Resource::Fuel);
            ticket.grant_minimum().unwrap();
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

/// Each variable-length target vector costs one fuel per entry regardless of selection.
#[test]
fn metered_vectors() {
    for branches in [true, false] {
        let mut baseline = None;
        for count in [0, 1, 2, 127, 128, 255, 1024, 16384] {
            let program = if branches {
                format!(
                    include_str!("example_cases/metered_branches.wat.in"),
                    labels = "0 ".repeat(count)
                )
            } else {
                format!(
                    include_str!("example_cases/metered_handlers.wat.in"),
                    handlers = include_str!("example_cases/catch_all.raw.wat").repeat(count)
                )
            };
            let bytes = wat(&program);
            let host = Local::default();
            let module = parse(&host, &bytes, Limits::default()).unwrap();
            let mut policy = Policy::default();
            policy.set(Resource::Fuel, Limit::Finite(0));
            let mut store = Store::new(&host, policy);
            let instance = fund(&host, store.instantiate(&module, |_, _, _| None)).unwrap();
            let f = store.entry(instance, "run").unwrap();
            let before = store.spent();
            let mut requests = Vec::new();
            {
                let mut invocation = pin!(store.invoke(f, &[]));
                loop {
                    if let Poll::Ready(result) = poll(invocation.as_mut()) {
                        assert!(result.unwrap().raw().is_empty());
                        break;
                    }
                    let ticket = host.pump.request().unwrap();
                    requests.push(ticket.request().minimum());
                    ticket.grant_minimum().unwrap();
                }
            }
            let spent = store.spent() - before;
            if count > 2 {
                assert_eq!(requests.iter().filter(|n| n.get() == count).count(), 1);
            }
            assert_eq!(spent, *baseline.get_or_insert(spent) + count);
        }
    }
}

/// Scalar and SIMD sign instructions only change sign bits. Neither
/// operand may be widened, even for a subnormal or a signaling NaN.
#[test]
fn sign_operations_preserve_status_and_payload() {
    const SIGN: u32 = (-0.0_f32).to_bits();
    const ONE: u32 = 1.0_f32.to_bits();
    const SUBNORMAL: u32 = 1;
    const SIGNALING: u32 = f32::INFINITY.to_bits() | 1;

    let host = Local::default();
    let bytes = wat(include_str!("example_cases/sign.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for magnitude in [0, ONE, f32::NAN.to_bits(), SIGNALING, SUBNORMAL] {
        for sign in [0, SIGN] {
            let bits = magnitude | sign;
            for (name, expected) in [
                ("sign", ONE | sign),
                ("magnitude", magnitude | SIGN),
                ("abs", magnitude),
                ("neg", bits ^ SIGN),
                ("vector_abs", magnitude),
                ("vector_neg", bits ^ SIGN),
            ] {
                let entry = store.entry(instance, name).unwrap();
                let args = [Value::F32(bits)];
                let result = jillclimb_float_status::assert_status_preserved(|| {
                    run(store.invoke(entry, &args))
                })
                .unwrap();
                assert_eq!(result.raw(), [Value::F32(expected)], "{name} {bits:x}");
            }
        }
    }
}
