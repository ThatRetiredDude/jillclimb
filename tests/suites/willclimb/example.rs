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
use willclimb_interpreter::{
    Error, Extern, HostError, Limit, Limits, Policy, Reference, Resource, Store, Trap, Value, parse,
};

const ADD: &str = r#"(module
    (global (export "count") (mut i32) (i32.const 0))
    (func (export "add") (param i32 i32) (result i32)
        global.get 0 i32.const 1 i32.add global.set 0
        local.get 0 local.get 1 i32.add))"#;

const CALL: &str = r#"(module
    (import "app" "echo" (func $echo (param i32) (result i32)))
    (memory 0 1)
    (func (export "run") (result i32)
        i32.const 41 call $echo
        i32.const 1 memory.grow drop
        i32.const 1 i32.add))"#;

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
    let source = wat(r#"(module
        (global (mut i32) (i32.const 0))
        (func (export "write") (param i32) local.get 0 global.set 0 unreachable)
        (func (export "read") (result i32) global.get 0))"#);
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

/// Host denial of physical storage for memory.grow is visible to the guest
/// as -1 and releases the reservation. Smaller growth can still succeed.
#[test]
fn failed_growth() {
    let host = Local {
        capacity_bytes: 65_536,
        ..Local::default()
    };
    let bytes = wat(r#"(module
        (memory (export "mem") i64 0)
        (func (export "grow") (param i64) (result i64) local.get 0 memory.grow))"#);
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

/// Limits on code, instances, frames and host calls stay hard bounds,
/// independent of CPU and allocation credit.
#[test]
fn hard_limits() {
    let host = Local::default();
    let bytes = wat(CALL);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for resource in [
        Resource::BytecodeBytes,
        Resource::Modules,
        Resource::Frames,
        Resource::HostOperations,
    ] {
        let min = if resource == Resource::BytecodeBytes {
            bytes.len()
        } else {
            1
        };
        for bound in [0, min, usize::MAX] {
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
        &wat(r#"(module
    (type $s (struct))
    (import "host" "result" (func $result (param i32) (result f64)))
    (global (export "g") i32 (i32.const 0))
    (func (export "accept") (param anyref))
    (func (export "struct") (result (ref $s)) struct.new $s)
    (func (export "echo") (param i32) (result f64) local.get 0 call $result)
    (func (export "null") ref.null exn throw_ref)
 )"#),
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
        &wat(r#"(module (memory 0 1)
    (func (export "grow") (result i32) i32.const 1 memory.grow))"#),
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
    use willclimb_interpreter::Step;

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
    let dispatch = |block: &str| {
        let bytes = wat(&format!(
            r#"(module (type $void (func))
              (func (export "dispatch") (param i32) (result i32)
                {} local.get 0 br_table 0 1 15
                end i32.const 20 return
                end i32.const 21 return
                {} i32.const 22))"#,
            block.repeat(16),
            "end ".repeat(14),
        ));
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
    assert_eq!(dispatch("block "), dispatch("block (type $void) "));
}
