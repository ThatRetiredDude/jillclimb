#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::fmt;
use std::future::{Future, pending};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use environment::{
    Assignment, BindingKind, EnvironmentHost, EnvironmentId, EnvironmentSlot, Environments,
};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use value::{StringId, Value};

const GLOBAL: EnvironmentId = EnvironmentId::GLOBAL;
const X: StringId = StringId::new(0);
const Y: StringId = StringId::new(1);

#[derive(Default)]
struct TestHost {
    cancelled: Cell<bool>,
    response: Cell<Response>,
}

impl Host for TestHost {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl EnvironmentHost for TestHost {
    type EnvironmentBuffer = Vec<EnvironmentSlot>;

    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        let count = match self.response.get() {
            Response::Ready => slots,
            Response::Short => slots - 1,
            Response::Long => slots + 1,
            Response::Refused => return Err(fmt::Error),
            Response::Pending => return pending().await,
        };
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(count).map_err(|_| fmt::Error)?;
        buffer.resize(count, EnvironmentSlot::default());
        Ok(buffer)
    }
}

#[derive(Default, Clone, Copy)]
enum Response {
    #[default]
    Ready,
    Short,
    Long,
    Refused,
    Pending,
}

fn done<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

/// Closures retain an outer cell after growth. An inner declaration shadows
/// it immediately, including before its initializer runs.
#[test]
fn shadowing_and_capture() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 2)).unwrap();
    let outer = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    env.initialize(outer, Value::Number(1.0)).unwrap();
    let capture = env.nest(GLOBAL).unwrap();
    assert_eq!(env.own(&host, &mut budget, capture, X), Ok(None));
    assert_eq!(env.resolve(&host, &mut budget, capture, X), Ok(Some(outer)));

    done(env.reserve(&host, &mut budget, 2)).unwrap();
    let block = env.nest(capture).unwrap();
    let local = env
        .create(&host, &mut budget, block, X, BindingKind::Immutable)
        .unwrap();
    assert_eq!(env.resolve(&host, &mut budget, block, X), Ok(Some(local)));
    assert_eq!(env.get(local), Ok(None));
    assert_eq!(
        env.set(local, Value::Null, false),
        Ok(Assignment::Uninitialized)
    );
    env.initialize(local, Value::Undefined).unwrap();
    assert_eq!(env.get(local), Ok(Some(Value::Undefined)));
    assert_eq!(env.initialize(local, Value::Null), Err(Fault::InvalidState));
    assert_eq!(
        env.set(local, Value::Null, false),
        Ok(Assignment::Immutable)
    );
    assert_eq!(env.set(outer, Value::Null, true), Ok(Assignment::Done));
    assert_eq!(env.resolve(&host, &mut budget, capture, X), Ok(Some(outer)));
    assert_eq!(env.get(outer), Ok(Some(Value::Null)));
    assert_eq!(env.get(local), Ok(Some(Value::Undefined)));
    assert_eq!(env.outer(block), Ok(Some(capture)));
    assert_eq!(env.outer(GLOBAL), Ok(None));
}

/// The inner name of a named function expression ignores assignment in
/// sloppy code and rejects it in strict code. Neither changes the binding.
#[test]
fn expression_name() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let name = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::FunctionName)
        .unwrap();
    env.initialize(name, Value::Null).unwrap();
    assert_eq!(env.set(name, Value::Undefined, false), Ok(Assignment::Done));
    assert_eq!(
        env.set(name, Value::Undefined, true),
        Ok(Assignment::Immutable)
    );
    assert_eq!(env.get(name), Ok(Some(Value::Null)));
}

/// An import aliases one direct cell. Initialization and later updates are
/// visible through the import; it can never be assigned or initialized.
#[test]
fn live_imports() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 4)).unwrap();
    let a = env.nest(GLOBAL).unwrap();
    let b = env.nest(GLOBAL).unwrap();
    let target = env
        .create(&host, &mut budget, a, X, BindingKind::Mutable)
        .unwrap();
    let import = env
        .create(&host, &mut budget, b, X, BindingKind::Import(target))
        .unwrap();
    assert_eq!(env.get(import), Ok(None));
    assert_eq!(
        env.set(import, Value::Null, true),
        Ok(Assignment::Immutable)
    );
    assert_eq!(
        env.initialize(import, Value::Null),
        Err(Fault::InvalidState)
    );
    env.initialize(target, Value::Null).unwrap();
    assert_eq!(env.get(import), Ok(Some(Value::Null)));
    assert_eq!(
        env.set(target, Value::Undefined, true),
        Ok(Assignment::Done)
    );
    assert_eq!(env.get(import), Ok(Some(Value::Undefined)));
    assert_eq!(
        env.create(&host, &mut budget, b, Y, BindingKind::Import(import)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        env.create(&host, &mut budget, a, X, BindingKind::Immutable),
        Err(Fault::InvalidState)
    );
}

/// A refused, malformed or dropped storage request never publishes or
/// charges a replacement. A subsequent valid growth preserves the old cell.
#[test]
fn growth_is_atomic() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let binding = env
            .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(binding, Value::Null).unwrap();
        for (response, failure) in [
            (Response::Short, Fault::Capacity),
            (Response::Long, Fault::Capacity),
            (Response::Refused, Fault::Host(fmt::Error)),
        ] {
            host.response.set(response);
            assert_eq!(done(env.reserve(&host, &mut budget, 1)), Err(failure));
            assert_eq!(budget.used(Resource::HostOperations), 0);
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                size_of::<EnvironmentSlot>()
            );
            assert_eq!(env.get(binding), Ok(Some(Value::Null)));
        }
        host.response.set(Response::Pending);
        {
            let future = pin!(env.reserve(&host, &mut budget, 1));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(budget.used(Resource::HostOperations), 0);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            size_of::<EnvironmentSlot>()
        );
        host.response.set(Response::Ready);
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            2 * size_of::<EnvironmentSlot>()
        );
        assert_eq!(env.get(binding), Ok(Some(Value::Null)));
    }
}

/// Pending cancellation releases both gauges and latches terminal failure
/// even when all optional quotas are disabled.
#[test]
fn cancel_pending_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        host.response.set(Response::Pending);
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut future = pin!(env.reserve(&host, &mut budget, 1));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            host.cancelled.set(true);
            assert_eq!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            );
        }
        assert_eq!(budget.used(Resource::HostOperations), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        host.cancelled.set(false);
        assert_eq!(
            done(env.reserve(&host, &mut budget, 1)),
            Err(Fault::Cancelled)
        );
    }
}

/// The live byte quota must cover both the old and the new buffers while
/// copying. Exact fits pass and one byte short fails before replacement.
#[test]
fn growth_counts_peak_bytes() {
    let host = TestHost::default();
    let width = size_of::<EnvironmentSlot>();
    for limit in [3 * width - 1, 3 * width] {
        let mut policy = Policy::permissive();
        policy.set(Resource::MemoryBytes, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let child = env.nest(GLOBAL).unwrap();
        let growth = done(env.reserve(&host, &mut budget, 1));
        if limit < 3 * width {
            assert_eq!(growth, Err(Fault::Exhausted(Resource::MemoryBytes)));
            assert_eq!(budget.used(Resource::MemoryBytes), width);
        } else {
            assert_eq!(growth, Ok(()));
            assert_eq!(budget.used(Resource::MemoryBytes), 2 * width);
        }
        assert_eq!(env.outer(child), Ok(Some(GLOBAL)));
    }
}

/// Deep parent traversal and destruction use constant stack space. Every
/// visited scope costs fuel, including those without local bindings.
#[test]
fn deep_empty_scopes() {
    let host = TestHost::default();
    let depth = 100_000;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(depth + 1));
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, depth)).unwrap();
    let mut scope = GLOBAL;
    for _ in 0..depth {
        scope = env.nest(scope).unwrap();
    }
    assert_eq!(env.resolve(&host, &mut budget, scope, X), Ok(None));
    assert_eq!(budget.used(Resource::Fuel), depth + 1);
    assert_eq!(
        env.resolve(&host, &mut budget, scope, X),
        Err(Fault::Exhausted(Resource::Fuel))
    );
}

/// Unpublished declarations disappear together. Per-iteration cells
/// share a parent but preserve independently captured values.
#[test]
fn loop_scope() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 3)).unwrap();
    let first = env.nest(GLOBAL).unwrap();
    {
        let mut group = env.declarations(first).unwrap();
        group
            .create(&host, &mut budget, Y, BindingKind::Immutable, None)
            .unwrap();
        assert!(group.contains(&host, &mut budget, Y).unwrap());
    }
    assert_eq!(env.own(&host, &mut budget, first, Y), Ok(None));
    let old = env
        .create(&host, &mut budget, first, X, BindingKind::Mutable)
        .unwrap();
    assert_eq!(
        done(env.clone_scope(&host, &mut budget, first)),
        Err(Fault::InvalidState)
    );
    env.initialize(old, Value::Null).unwrap();
    let next = done(env.clone_scope(&host, &mut budget, first)).unwrap();
    assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
    let new = env.own(&host, &mut budget, next, X).unwrap().unwrap();
    assert_ne!(old, new);
    assert_eq!(env.get(new), Ok(Some(Value::Null)));
    assert_eq!(env.set(new, Value::Undefined, true), Ok(Assignment::Done));
    assert_eq!(env.get(old), Ok(Some(Value::Null)));
    assert_eq!(env.environment(old.index()), Err(Fault::InvalidState));
    assert_eq!(env.environment(next.index()), Ok(next));
}

/// Arrows inherit both this and new.target from the nearest function,
/// even when it binds this to undefined.
#[test]
fn function_scope() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 3)).unwrap();
    let target = Some(value::ObjectId::new(42));
    let base = env.nest_function(GLOBAL, Value::Undefined, target).unwrap();
    let arrow = env.nest(base).unwrap();
    let nested = env.nest_function(arrow, Value::Null, None).unwrap();
    assert_eq!(env.this(&host, &mut budget, GLOBAL), Ok(None));
    assert_eq!(
        env.this(&host, &mut budget, arrow),
        Ok(Some(environment::FunctionBinding {
            this: Value::Undefined,
            new_target: target
        }))
    );
    assert_eq!(
        env.this(&host, &mut budget, nested),
        Ok(Some(environment::FunctionBinding {
            this: Value::Null,
            new_target: None
        }))
    );
}

/// A related allocation cannot publish an intermediate environment growth
/// on refusal or cancellation. Spent work survives a safe retry.
#[test]
fn grouped_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let id = env.nest(GLOBAL).unwrap();
        let bytes = size_of::<EnvironmentSlot>();
        assert_eq!(
            done(env.reserve_with(&host, &mut budget, 1, async |meter| {
                assert_eq!(meter.used(Resource::MemoryBytes), 3 * bytes);
                Err(Fault::Host(fmt::Error))
            })),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        {
            let future = pin!(env.reserve_with(&host, &mut budget, 1, async |meter| {
                let _reservation = meter.reserve(&host, Resource::MemoryBytes, 8)?;
                pending().await
            }));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::Fuel), 2);
        assert_eq!(env.nest(id), Err(Fault::Capacity));
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 2 * bytes);
        assert_eq!(env.outer(id), Ok(Some(GLOBAL)));
    }
}
