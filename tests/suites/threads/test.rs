//! Poll public interpreter futures on different threads without overlapping polls.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_host::{Local, RealmSlot, Wakes, poll, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, DynamicRequest, ExecutionError, ExtensionHost, ExtensionId, Fault,
    FuelPump, FuelState, Goal, Host, HostBinding, HostCall, HostResult, Limit, ModuleKey,
    ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, PumpError, Realm,
    Request, Resource, SnapshotError, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

const SCRIPT: &str =
    "var count = 19; try { count += pause(23); } catch (e) { count = -11; throw e; } count";
const IMPORT: &str = "var count = 0; import('dep').then(m => count += m.step); count";

#[derive(Default)]
struct Agent {
    pump: FuelPump<RealmSlot<FuelState>>,
    cancelled: AtomicBool,
    allow_import: jillclimb_host::Imports,
    resolutions: AtomicUsize,
    started: AtomicUsize,
    finished: AtomicUsize,
    throws: bool,
}

impl Host for Agent {
    type Error = TryReserveError;

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl jillclimb_interpreter::ImportHost for Agent {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.allow_import
    }
}

jillclimb_host::implement_storage!(Agent; imports);

impl ExtensionHost for Agent {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service.index(), 7);
        self.started.fetch_add(1, SeqCst);
        suspend().await;
        self.finished.fetch_add(1, SeqCst);
        let input = call.arguments()[0];
        Ok(Some(if self.throws {
            HostResult::Throw(input)
        } else {
            HostResult::Return(input)
        }))
    }
}

impl ModuleLoader for Agent {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        suspend().await;
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        _: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        Ok(ModuleResolution::Denied)
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        self.resolutions.fetch_add(1, SeqCst);
        suspend().await;
        assert_eq!(request.referrer().source(), Some(IMPORT));
        assert!(request.specifier().iter().copied().eq("dep".encode_utf16()));
        Ok(ModuleResolution::Module(ModuleKey(0)))
    }
}

#[derive(Clone, Copy)]
enum Action {
    Resume,
    Throw,
    Cancel,
    Drop,
}

async fn suspend() {
    let mut first = true;
    poll_fn(|cx| {
        if first {
            first = false;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

fn start<F>(future: Pin<&mut F>)
where
    F: Future + Send,
{
    // Joining the worker ends its borrow of this exact pinned future.
    // The calling thread then owns the next poll or the pending drop.
    thread::scope(|scope| {
        scope
            .spawn(move || {
                assert!(
                    future
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            })
            .join()
            .unwrap();
    });
}

fn program(source: &str, goal: Goal) -> Program<Vec<u8>> {
    run(pin!(compile(
        &Local,
        source,
        CompileOptions {
            goal,
            strict: false
        },
        &Policy::default()
    )))
    .unwrap()
}

fn install(realm: &Realm<'_, Agent>) {
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(7),
    };
    run(pin!(realm.install(None, "pause", binding))).unwrap();
}

fn busy(realm: &Realm<'_, Agent>, script: &Program<Vec<u8>>) {
    assert!(matches!(
        realm.used(Resource::Fuel),
        Err(ExecutionError::Busy)
    ));
    assert!(matches!(
        run(pin!(realm.execute(script))),
        Err(ExecutionError::Busy)
    ));
    assert!(matches!(
        realm.error_kind(Value::Null),
        Err(ExecutionError::Busy)
    ));
    let mut output = Output::new(Encoding::Fixed);
    assert!(matches!(
        realm.snapshot(&mut output),
        Err(SnapshotError::Busy)
    ));
    assert!(output.bytes().is_empty());
}

/// A suspended host call stays exclusive across OS threads. Completion and
/// guest exceptions commit effects. Drop or cancellation retires dirty state.
#[test]
fn transfer_suspended_extension() {
    check_transfer(&program(SCRIPT, Goal::Script));
}

fn check_transfer(script: &Program<Vec<u8>>) {
    let read = program("count", Goal::Script);
    let other = program("var count = 97; count", Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        for action in [Action::Resume, Action::Throw, Action::Cancel, Action::Drop] {
            let host = Agent {
                throws: matches!(action, Action::Throw),
                ..Agent::default()
            };
            let realm = Realm::new(&host, &policy);
            let sibling = Realm::new(&host, &policy);
            install(&realm);
            {
                let mut execution = pin!(realm.execute(script));
                start(execution.as_mut());
                assert_eq!(host.started.load(SeqCst), 1);
                assert_eq!(host.finished.load(SeqCst), 0);
                busy(&realm, &read);
                assert_eq!(
                    run(pin!(sibling.execute(&other))).unwrap(),
                    Value::Number(97.0)
                );
                match action {
                    Action::Resume => assert_eq!(run(execution).unwrap(), Value::Number(42.0)),
                    Action::Throw => assert!(matches!(
                        run(execution),
                        Err(ExecutionError::Exception(Value::Number(23.0)))
                    )),
                    Action::Cancel => {
                        host.cancelled.store(true, SeqCst);
                        assert!(matches!(
                            run(execution),
                            Err(ExecutionError::Fault(Fault::Cancelled))
                        ));
                    }
                    Action::Drop => {}
                }
            }
            host.cancelled.store(false, SeqCst);
            assert_eq!(host.started.load(SeqCst), 1);
            assert_eq!(
                host.finished.load(SeqCst),
                usize::from(matches!(action, Action::Resume | Action::Throw))
            );
            let result = run(pin!(realm.execute(&read)));
            match action {
                Action::Resume => assert_eq!(result.unwrap(), Value::Number(42.0)),
                Action::Throw => assert_eq!(result.unwrap(), Value::Number(-11.0)),
                Action::Cancel | Action::Drop => assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::InvalidState))
                )),
            }
            assert_eq!(
                run(pin!(sibling.execute(&read))).unwrap(),
                Value::Number(97.0)
            );
        }
    }
}

/// A failed zip step closes live inputs in reverse order even when a
/// return getter suspends across threads. Guest errors cannot mask a stop.
#[test]
fn transfer_during_iterator_close() {
    let script = program(
        r"
        const cause = {};
        let trace = '';
        const left = {
            next(){ return {value: undefined} },
            return(){ trace += 'L'; throw 1 }
        };
        const middle = {
            next(){ return {get value(){ trace += 'M'; throw cause }} },
            return(){ trace += '!' }
        };
        const right = {
            next(){ trace += '!' },
            get return(){
                trace += 'R';
                pause(42);
                return function(){ trace += this === right ? 'r' : '!'; return 0 };
            }
        };
        const it = Iterator.zip([left, middle, right], {mode:'strict'});
        let caught;
        try { it.next() } catch(e) { caught = e }
        caught === cause && it.next().done && it.return().done
        ",
        Goal::Script,
    );
    let read = program(
        "trace === 'MRrL' ? 1 : trace === 'MRL' ? 2 : 0",
        Goal::Script,
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for action in [Action::Resume, Action::Throw, Action::Cancel, Action::Drop] {
            let host = Agent {
                throws: matches!(action, Action::Throw),
                ..Agent::default()
            };
            let realm = Realm::new(&host, &policy);
            install(&realm);
            {
                let mut execution = pin!(realm.execute(&script));
                start(execution.as_mut());
                busy(&realm, &read);
                assert_eq!(host.started.load(SeqCst), 1);
                assert_eq!(host.finished.load(SeqCst), 0);
                match action {
                    Action::Resume | Action::Throw => {
                        assert_eq!(run(execution).unwrap(), Value::Boolean(true));
                    }
                    Action::Cancel => {
                        host.cancelled.store(true, SeqCst);
                        assert!(matches!(
                            run(execution),
                            Err(ExecutionError::Fault(Fault::Cancelled))
                        ));
                    }
                    Action::Drop => {}
                }
            }
            host.cancelled.store(false, SeqCst);
            let result = run(pin!(realm.execute(&read)));
            match action {
                Action::Resume => assert_eq!(result.unwrap(), Value::Number(1.)),
                Action::Throw => assert_eq!(result.unwrap(), Value::Number(2.)),
                Action::Cancel | Action::Drop => assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::InvalidState))
                )),
            }
            assert_eq!(
                host.finished.load(SeqCst),
                usize::from(matches!(action, Action::Resume | Action::Throw))
            );
        }
    }
}

/// A one-unit shortfall parks after the host effect. A new poller and
/// an exact grant finish the same task without repeating the callback.
#[test]
fn transfer_preserves_fuel() {
    check_fuel(&program(SCRIPT, Goal::Script));
}

fn check_fuel(script: &Program<Vec<u8>>) {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        install(&realm);
        let mut reference = pin!(realm.execute(script));
        start(reference.as_mut());
        assert_eq!(run(reference).unwrap(), Value::Number(42.0));
        let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        let fuel = saved.budget().used(Resource::Fuel);
        for allowance in [fuel - 1, fuel] {
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(allowance));
            let host = Agent::default();
            let realm = Realm::new(&host, &limited);
            install(&realm);
            let mut execution = pin!(realm.execute(script));
            start(execution.as_mut());
            busy(&realm, script);
            if allowance < fuel {
                assert!(poll(execution.as_mut()).is_pending());
                let ticket = host.pump.request().unwrap();
                assert_eq!(ticket.request().resource, Resource::Fuel);
                assert_eq!(ticket.request().minimum.get(), 1);
                busy(&realm, script);
                assert_eq!(host.finished.load(SeqCst), 1);
                ticket.grant(ticket.request().minimum).unwrap();
            }
            assert_eq!(run(execution).unwrap(), Value::Number(42.0));
            assert_eq!(host.started.load(SeqCst), 1);
            assert_eq!(host.finished.load(SeqCst), 1);
            let resumed = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            assert_eq!(resumed.budget().used(Resource::Fuel), fuel);
        }
    }
}

/// CPU and live bytes can start at zero. Grants resume the same task
/// independently and cannot buy work from the other account.
#[test]
fn execution_and_allocation_credit() {
    let host = Agent::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    let script = program("let count = 41; ++count", Goal::Script);
    let mut task = pin!(realm.execute(&script));
    start(task.as_mut());
    busy(&realm, &script);
    let cpu = host.pump.request().unwrap();
    assert_eq!(cpu.request().resource, Resource::Fuel);
    cpu.grant(NonZeroUsize::new(10_000_000).unwrap()).unwrap();
    assert!(poll(task.as_mut()).is_pending());
    let bytes = host.pump.request().unwrap();
    assert_eq!(bytes.request().resource, Resource::MemoryBytes);
    assert!(cpu.grant(NonZeroUsize::MIN).is_err());
    bytes
        .grant(NonZeroUsize::new(64 * 1024 * 1024).unwrap())
        .unwrap();
    assert_eq!(run(task).unwrap(), Value::Number(42.0));
    assert!(host.pump.request().is_none());
}

/// Repeated CPU and memory grants keep prior writes and a completed host
/// call intact. Unfunded polls never wake the executor.
#[test]
fn single_step_through_host_call_and_allocation() {
    let host = Agent::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    policy.set(Resource::MemoryBytes, Limit::Finite(4 * 1024 * 1024));
    let realm = Realm::new(&host, &policy);
    install(&realm);
    let script = program(
        "var n = 0; for (let i = 0; i < 10; ++i) ++n;
         n += pause(32); var b = new Uint8Array(4194304); b[0] = n; b[0]",
        Goal::Script,
    );
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    let mut task = pin!(realm.execute(&script));
    let mut cpu = 0;
    let mut allocated_after_call = false;
    loop {
        let before = wakes.0.load(SeqCst);
        if let Poll::Ready(result) = task.as_mut().poll(&mut cx) {
            assert_eq!(result.unwrap(), Value::Number(42.0));
            break;
        }
        let Some(ticket) = host.pump.request() else {
            assert_eq!(host.started.load(SeqCst), 1);
            assert_eq!(host.finished.load(SeqCst), 0);
            continue;
        };
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(wakes.0.load(SeqCst), before);
        let request = ticket.request();
        match request.resource {
            Resource::Fuel => cpu += 1,
            Resource::MemoryBytes => allocated_after_call |= host.finished.load(SeqCst) == 1,
            unexpected => panic!("unexpected grant for {unexpected:?}"),
        }
        ticket.grant(request.minimum).unwrap();
        assert_eq!(wakes.0.load(SeqCst), before + 1);
    }
    assert!(cpu > 10 && allocated_after_call);
    assert_eq!(host.started.load(SeqCst), 1);
    assert_eq!(host.finished.load(SeqCst), 1);
}

/// A parked loop does not consume credit when polled again. Cancellation
/// withdraws the request and never runs a guest catch or finally block.
#[test]
fn stop_a_parked_loop() {
    let host = Agent::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(32));
    let realm = Realm::new(&host, &policy);
    let script = program("try { while (true) {} } finally { throw 1 }", Goal::Script);
    let mut task = pin!(realm.execute(&script));
    for _ in 0..3 {
        start(task.as_mut());
        let ticket = host.pump.request().unwrap();
        assert!(poll(task.as_mut()).is_pending());
        ticket.grant(ticket.request().minimum).unwrap();
    }
    assert!(poll(task.as_mut()).is_pending());
    host.cancelled.store(true, SeqCst);
    host.pump.wake();
    assert!(matches!(
        run(task),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
    assert!(host.pump.request().is_none());
}

/// While an outer next getter is suspended, a nested consumer must retain
/// its own receiver, cached next and close order across thread transfers.
#[test]
fn transfer_nested_iterator() {
    let source = r"
        var count = 19;
        let log = '', stepped = false;
        function mark(event) {
            log += event;
            if (event === 'PAUSE' && pause(23) !== 23) throw 1;
        }
        const inner = {
            get [Symbol.iterator]() {
                mark('i');
                return function() { if (this !== inner) throw 2; mark('I'); return this };
            },
            get next() {
                mark('n');
                return function() {
                    if (this !== inner || stepped) throw 3;
                    stepped = true;
                    mark('N');
                    return { value: 23 };
                };
            },
            get return() {
                mark('r');
                return function() { if (this !== inner) throw 4; mark('R'); return {} };
            }
        };
        const outer = {
            get next() {
                mark('o');
                const wrapped = Iterator.from(inner);
                delete inner.next;
                if (!wrapped.some(v => { mark('p'); return v === 23 })) throw 5;
                return function() {
                    if (this !== outer) throw 6;
                    mark('O');
                    return { done: true, get value() { throw 7 } };
                };
            },
            get return() { log += 'unexpected'; throw 8 }
        };
        try {
            if (Iterator.prototype.some.call(outer, () => true)) throw 9;
            if (log !== 'oiInNprRO') throw 10;
            count += 23;
        } catch (error) {
            count = log === 'THROWN' ? -11 : -12;
            throw error;
        }
        count
    ";
    for (phase, thrown) in [
        ("o", "o"),
        ("i", "oi"),
        ("I", "oiI"),
        ("n", "oiIn"),
        ("N", "oiInN"),
        // A predicate throw still looks up and calls the inner return.
        ("p", "oiInNprR"),
        ("r", "oiInNpr"),
        ("R", "oiInNprR"),
        ("O", "oiInNprRO"),
    ] {
        let source = source.replace("PAUSE", phase).replace("THROWN", thrown);
        let script = program(&source, Goal::Script);
        check_transfer(&script);
        check_fuel(&script);
    }
}

/// Dropping module preparation on a different thread before publication
/// preserves the guest state and permits another attempt on the same realm.
#[test]
fn transfer_suspended_module() {
    let setup = program("var count = 7; count", Goal::Script);
    let read = program("count", Goal::Script);
    let modules = [program("globalThis.count += 35", Goal::Module)];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        assert_eq!(
            run(pin!(realm.execute(&setup))).unwrap(),
            Value::Number(7.0)
        );
        {
            let mut link = pin!(realm.execute_module(ModuleKey(0), &modules, &host));
            start(link.as_mut());
            busy(&realm, &read);
        }
        assert_eq!(run(pin!(realm.execute(&read))).unwrap(), Value::Number(7.0));
        let mut retry = pin!(realm.execute_module(ModuleKey(0), &modules, &host));
        start(retry.as_mut());
        assert_eq!(run(retry).unwrap(), Value::Undefined);
        assert_eq!(
            run(pin!(realm.execute(&read))).unwrap(),
            Value::Number(42.0)
        );
    }
}

/// Two simultaneous callers cannot take the same realm. The losing call
/// has no guest effects and may retry after the winner publishes.
#[test]
fn competing_calls_have_one_owner() {
    let setup = program(
        "var total = 3; function add(x) { total += x; return total += pause(x); } add",
        Goal::Script,
    );
    let read = program("total", Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        install(&realm);
        let Value::Object(add) = run(pin!(realm.execute(&setup))).unwrap() else {
            panic!("missing guest function")
        };
        let mut left = pin!(realm.call(add, Value::Undefined, &[Value::Number(3.0)]));
        let mut right = pin!(realm.call(add, Value::Undefined, &[Value::Number(5.0)]));
        let gate = Barrier::new(2);
        let (a, b) = thread::scope(|scope| {
            let other = scope.spawn(|| {
                gate.wait();
                right.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            });
            gate.wait();
            let first = left.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            (first, other.join().unwrap())
        });
        let (owner, expected, retry) = match (a, b) {
            (Poll::Pending, Poll::Ready(Err(ExecutionError::Busy))) => (left, 9.0, 5.0),
            (Poll::Ready(Err(ExecutionError::Busy)), Poll::Pending) => (right, 13.0, 3.0),
            unexpected => panic!("competing calls returned {unexpected:?}"),
        };
        assert_eq!(host.started.load(SeqCst), 1);
        assert_eq!(host.finished.load(SeqCst), 0);
        busy(&realm, &read);
        assert_eq!(run(owner).unwrap(), Value::Number(expected));
        assert_eq!(host.finished.load(SeqCst), 1);

        let args = [Value::Number(retry)];
        let mut later = pin!(realm.call(add, Value::Undefined, &args));
        start(later.as_mut());
        assert_eq!(run(later).unwrap(), Value::Number(19.0));
        assert_eq!(
            run(pin!(realm.execute(&read))).unwrap(),
            Value::Number(19.0)
        );
        assert_eq!(host.started.load(SeqCst), 2);
        assert_eq!(host.finished.load(SeqCst), 2);
    }
}

/// Dropping a transferred import or revoking its grant in either the resolver
/// or graph reservation keeps the job pending. Retry must authorize it anew.
#[test]
fn transfer_suspended_import() {
    let enqueue = program(IMPORT, Goal::Script);
    let read = program("count", Goal::Script);
    let modules = [program("count += 1; export const step = 41", Goal::Module)];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        host.allow_import.set(true);
        assert_eq!(
            run(pin!(realm.execute(&enqueue))).unwrap(),
            Value::Number(0.0)
        );
        for at_storage in [false, true] {
            for revoke in [false, true] {
                {
                    let mut job = pin!(realm.run_next_module_job(&modules, &host));
                    start(job.as_mut());
                    if at_storage {
                        start(job.as_mut());
                    }
                    busy(&realm, &read);
                    if revoke {
                        host.allow_import.set(false);
                        assert!(matches!(
                            run(job),
                            Err(ExecutionError::Fault(Fault::MissingCapability(
                                Capability::ModuleLoader
                            )))
                        ));
                        host.allow_import.set(true);
                    }
                }
                assert_eq!(realm.pending_module(|_| ()).unwrap(), Some(()));
                assert_eq!(run(pin!(realm.execute(&read))).unwrap(), Value::Number(0.0));
            }
        }
        let mut job = pin!(realm.run_next_module_job(&modules, &host));
        start(job.as_mut());
        start(job.as_mut());
        assert!(run(job).unwrap());
        assert_eq!(host.resolutions.load(SeqCst), 5);
        assert_eq!(run(pin!(realm.execute(&read))).unwrap(), Value::Number(1.0));
        // Resolve the import with its namespace, then run the user reaction.
        assert!(run(pin!(realm.run_next_job())).unwrap());
        assert_eq!(run(pin!(realm.execute(&read))).unwrap(), Value::Number(1.0));
        assert!(run(pin!(realm.run_next_job())).unwrap());
        assert!(!run(pin!(realm.run_next_job())).unwrap());
        assert_eq!(
            run(pin!(realm.execute(&read))).unwrap(),
            Value::Number(42.0)
        );
    }
}

/// Cancelling a transferred load at either suspension remains terminal even
/// after the host resets its signal. No later poll can authorize another load.
#[test]
fn cancel_transferred_import() {
    let enqueue = program(IMPORT, Goal::Script);
    let modules = [program("export const step = 42", Goal::Module)];
    for policy in [Policy::default(), Policy::permissive()] {
        for at_storage in [false, true] {
            let host = Agent::default();
            let realm = Realm::new(&host, &policy);
            host.allow_import.set(true);
            assert_eq!(
                run(pin!(realm.execute(&enqueue))).unwrap(),
                Value::Number(0.0)
            );
            let mut job = pin!(realm.run_next_module_job(&modules, &host));
            start(job.as_mut());
            if at_storage {
                start(job.as_mut());
            }
            host.cancelled.store(true, SeqCst);
            assert!(matches!(
                run(job),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            host.cancelled.store(false, SeqCst);
            assert!(matches!(
                run(pin!(realm.run_next_module_job(&modules, &host))),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            assert_eq!(host.resolutions.load(SeqCst), 1);
        }
    }
}

/// Repeated prefixes in direct, split and replacement searches span grants
/// and threads without repeating comparisons, coercions or callbacks.
#[test]
fn transfer_during_string_search() {
    for check in [
        "s.indexOf(n) === 24",
        "s.lastIndexOf(n, 23) === -1",
        "s.split(n).length === 2",
        "(needle + s).replaceAll(n, 'x') === expected",
        "(needle + s).replaceAll(n, () => { ++calls; return 'x'; }) === expected && calls === 2",
    ] {
        let script = program(
            &format!(
                "var conversions = 0, calls = 0, needle = 'aaaaaaaab';
                var s = 'a'.repeat(32) + 'b', expected = 'x' + 'a'.repeat(24) + 'x';
                var n = {{ toString() {{ ++conversions; return needle; }} }};
                {check} && conversions === 1"
            ),
            Goal::Script,
        );
        check_search(&script);
    }
}

fn check_search(script: &Program<Vec<u8>>) {
    let host = Agent::default();
    let mut policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    assert_eq!(
        run(pin!(realm.execute(script))).unwrap(),
        Value::Boolean(true)
    );
    let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    let mut task = pin!(realm.execute(script));
    let mut consecutive = 0;
    let mut transferred = false;
    loop {
        if let Poll::Ready(result) = poll(task.as_mut()) {
            assert_eq!(result.unwrap(), Value::Boolean(true));
            break;
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource, Resource::Fuel);
        consecutive = if request.minimum.get() == 1 {
            consecutive + 1
        } else {
            0
        };
        ticket.grant(request.minimum).unwrap();
        if consecutive == 200 && !transferred {
            start(task.as_mut());
            transferred = true;
        }
    }
    assert!(transferred);
    let resumed = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    assert_eq!(
        resumed.budget().used(Resource::Fuel),
        saved.budget().used(Resource::Fuel)
    );
}

/// One snapshot request follows a turn across CPU and host suspension.
/// Release wakes the latest poller, and both the effect and image occur once.
#[test]
fn snapshot_after_suspended_turn() {
    let host = Agent::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    install(&realm);
    let script = program(SCRIPT, Goal::Script);
    let mut task = pin!(realm.execute(&script));
    start(task.as_mut());

    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = {
        let mut save = pin!(realm.wait_snapshot(&mut output));
        let first = Arc::new(Wakes::default());
        let last = Arc::new(Wakes::default());
        for wakes in [&first, &last] {
            let waker = Waker::from(Arc::clone(wakes));
            assert!(
                save.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
        }
        let mut duplicate = Output::new(Encoding::Fixed);
        assert!(matches!(
            run(realm.wait_snapshot(&mut duplicate)),
            Err(SnapshotError::Busy)
        ));
        assert!(duplicate.bytes().is_empty());
        host.pump
            .request()
            .unwrap()
            .grant(NonZeroUsize::new(1_000_000).unwrap())
            .unwrap();
        start(task.as_mut());
        assert_eq!(last.0.load(SeqCst), 0);
        assert_eq!(run(task).unwrap(), Value::Number(42.0));
        assert_eq!(first.0.load(SeqCst), 0);
        assert_eq!(last.0.load(SeqCst), 1);
        thread::scope(|s| s.spawn(|| run(save)).join().unwrap()).unwrap()
    };
    let mut immediate = Output::new(Encoding::Fixed);
    run(realm.wait_snapshot(&mut immediate)).unwrap();
    assert_eq!(immediate.bytes(), output.bytes());
    let restored = run(Realm::restore(
        &host,
        &Policy::default(),
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    assert_eq!(
        run(restored.execute(&program("count", Goal::Script))).unwrap(),
        Value::Number(42.0)
    );
    assert_eq!(host.finished.load(SeqCst), 1);
}

/// Cancellation wakes only the registered waiter. Retirement during a
/// later wait wakes it with a permanent error and leaves the writer empty.
#[test]
fn interrupt_snapshot_wait() {
    let host = Agent::default();
    let realm = Realm::new(&host, &Policy::default());
    install(&realm);
    let script = program(SCRIPT, Goal::Script);
    let mut output = Output::new(Encoding::Fixed);
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    let mut save = pin!(realm.wait_snapshot(&mut output));
    {
        let mut task = pin!(realm.execute(&script));
        start(task.as_mut());
        let mut withdrawn = Output::new(Encoding::Fixed);
        {
            let mut cancelled = pin!(realm.wait_snapshot(&mut withdrawn));
            assert!(cancelled.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, SeqCst);
            realm.wake_snapshot();
            assert_eq!(wakes.0.load(SeqCst), 1);
            assert!(matches!(
                run(cancelled),
                Err(SnapshotError::Fault(Fault::Cancelled))
            ));
        }
        host.cancelled.store(false, SeqCst);
        assert!(withdrawn.bytes().is_empty());
        assert!(save.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(wakes.0.load(SeqCst), 2);
    assert!(matches!(
        run(save),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
}

/// When a snapshot races a lease release, either the first poll captures
/// the turn or the releasing thread wakes the registered executor.
#[test]
fn snapshot_registration_races_release() {
    let script = program("6 * 7", Goal::Script);
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    for _ in 0..32 {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        let mut task = pin!(realm.execute(&script));
        assert!(poll(task.as_mut()).is_pending());
        host.pump
            .request()
            .unwrap()
            .grant(NonZeroUsize::new(1024).unwrap())
            .unwrap();
        let mut output = Output::new(Encoding::Fixed);
        let mut save = pin!(realm.wait_snapshot(&mut output));
        let wakes = Arc::new(Wakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        let gate = Barrier::new(2);
        let result = thread::scope(|s| {
            let runner = s.spawn(|| {
                gate.wait();
                run(task).unwrap()
            });
            gate.wait();
            let result = save.as_mut().poll(&mut Context::from_waker(&waker));
            assert_eq!(runner.join().unwrap(), Value::Number(42.0));
            result
        });
        let saved = if let Poll::Ready(result) = result {
            result.unwrap()
        } else {
            assert_eq!(wakes.0.load(SeqCst), 1);
            run(save).unwrap()
        };
        assert!(saved.budget().used(Resource::Fuel) > 0);
    }
}
