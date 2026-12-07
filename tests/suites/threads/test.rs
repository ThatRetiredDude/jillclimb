//! Poll public interpreter futures on different threads without overlapping polls.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Goal, Host, HostBinding,
    HostCall, HostResult, Limit, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution,
    ModuleSlot, Policy, Program, Realm, Resource, SnapshotError, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

const SCRIPT: &str =
    "var count = 19; try { count += pause(23); } catch (e) { count = -11; throw e; } count";

#[derive(Default)]
struct Agent {
    cancelled: AtomicBool,
    started: AtomicUsize,
    finished: AtomicUsize,
    throws: bool,
}

impl Host for Agent {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

jillclimb_host::implement_storage!(Agent);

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
    let script = program(SCRIPT, Goal::Script);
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
                let mut execution = pin!(realm.execute(&script));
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

/// Changing the poller cannot replenish fuel. A budget one unit short
/// produces a fuel fault after the extension resumes in either preset.
#[test]
fn transfer_preserves_fuel() {
    let script = program(SCRIPT, Goal::Script);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Agent::default();
        let realm = Realm::new(&host, &policy);
        install(&realm);
        let mut reference = pin!(realm.execute(&script));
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
            let mut execution = pin!(realm.execute(&script));
            start(execution.as_mut());
            busy(&realm, &script);
            let result = run(execution);
            assert_eq!(host.finished.load(SeqCst), 1);
            if allowance == fuel {
                assert_eq!(result.unwrap(), Value::Number(42.0));
            } else {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
                ));
            }
        }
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
