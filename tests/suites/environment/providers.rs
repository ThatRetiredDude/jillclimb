//! Use an independent scope provider alone and through the public runtime.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb_environment::{Assignment, BindingKind, EnvironmentId, Environments};
use jillclimb_host::{Local, implement_storage, storage};
use jillclimb_interpreter::{
    Budget, Cancellation, CompileOptions, EnvironmentAccess, ExecutionError, ExtensionHost, Fault,
    Host, Limit, Policy, Realm, Resource, SnapshotError, StringId, Value, compile,
};
use jillclimb_scope_provider::Scopes;
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! remaining_storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, n: usize) -> Result<Self::$buffer, Self::Error> {
            storage(n).map_err(Failure::OtherStorage)
        }
    };
}

#[derive(Default)]
struct Requests {
    storage: Scopes,
    selections: AtomicUsize,
}

impl Cancellation for Requests {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl EnvironmentAccess for Requests {
    type EnvironmentError = Failure;
    type EnvironmentStorage = Scopes;

    fn environment_provider(&self) -> &Scopes {
        self.selections.fetch_add(1, Relaxed);
        &self.storage
    }
}

struct Signal(bool);

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct Services(Requests);

impl Host for Services {
    type Error = Failure;

    fn cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

impl EnvironmentAccess for Services {
    type EnvironmentError = Failure;
    type EnvironmentStorage = Scopes;

    fn environment_provider(&self) -> &Scopes {
        self.0.environment_provider()
    }
}

impl ExtensionHost for Services {}
implement_storage!(Services => remaining_storage; environments = custom);

#[derive(Debug)]
enum Failure {
    ScopeStorage(TryReserveError),
    OtherStorage(TryReserveError),
}

impl From<TryReserveError> for Failure {
    fn from(cause: TryReserveError) -> Self {
        Self::ScopeStorage(cause)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ScopeStorage(_) => "scope storage refused",
            Self::OtherStorage(_) => "other storage refused",
        })
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::ScopeStorage(cause) | Self::OtherStorage(cause) => Some(cause),
        }
    }
}

fn run<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    jillclimb_host::run(future)
}

/// Only a request admitted by both live quotas may select a provider.
/// Cancellation observed by a binding operation also prevents later growth.
#[test]
fn admission_precedes_selection() {
    for policy in [Policy::default(), Policy::permissive()] {
        let requests = Requests::default();
        let mut scopes = Environments::<Requests>::new();
        {
            let resource = Resource::MemoryBytes;
            let mut limited = policy.clone();
            limited.set(resource, Limit::Finite(0));
            let mut budget = Budget::new(&limited);
            assert!(matches!(
                run(scopes.reserve(&requests, &mut budget, 1)),
                Err(Fault::Exhausted(which)) if which == resource
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            scopes.own(
                &Signal(true),
                &mut budget,
                EnvironmentId::GLOBAL,
                StringId::new(0)
            ),
            Err(Fault::Cancelled)
        ));
        assert!(matches!(
            run(scopes.reserve(&requests, &mut budget, 1)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(requests.selections.load(Relaxed), 0);
    }
}

/// Binding access needs only a cancellation signal. Failed growth preserves
/// the previous index, value and live charges, and a retry clones independently.
#[test]
fn isolated_iteration_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let requests = Requests::default();
        let mut scopes = Environments::<Requests>::new();
        let arena: &mut Environments<Services> = &mut scopes;
        // Reserve one spare slot. Its index is observable, but a two-slot clone must grow.
        run(arena.reserve(&requests, &mut budget, 3)).unwrap();
        let signal = Signal(false);
        let first = arena
            .nest_checked(&signal, &mut budget, EnvironmentId::GLOBAL)
            .unwrap();
        let name = StringId::new(0);
        let id = arena
            .create(&signal, &mut budget, first, name, BindingKind::Mutable)
            .unwrap();
        arena
            .initialize(&signal, &mut budget, id, Value::Number(1.0))
            .unwrap();
        assert_eq!(requests.selections.load(Relaxed), 1);
        let memory = budget.used(Resource::MemoryBytes);
        let next = arena.next_index().unwrap();
        requests.storage.deny(true);
        let fault = run(arena.clone_scope(&requests, &mut budget, first)).unwrap_err();
        assert!(matches!(fault, Fault::Host(Failure::ScopeStorage(_))));
        assert!(
            fault
                .source()
                .unwrap()
                .source()
                .unwrap()
                .is::<TryReserveError>()
        );

        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert_eq!(arena.next_index().unwrap(), next);
        requests.storage.deny(false);
        let sibling = run(arena.clone_scope(&requests, &mut budget, first)).unwrap();
        let copy = arena
            .resolve(&signal, &mut budget, sibling, name)
            .unwrap()
            .unwrap();
        assert_ne!(id, copy);
        assert_eq!(arena.get(copy).unwrap(), Some(Value::Number(1.0)));
        assert!(matches!(
            arena.set(&signal, &mut budget, copy, Value::Number(2.0), true),
            Ok(Assignment::Done)
        ));
        assert_eq!(arena.get(copy).unwrap(), Some(Value::Number(2.0)));
        assert_eq!(arena.get(id).unwrap(), Some(Value::Number(1.0)));
    }
}

/// A fresh provider owns restored bindings in both encodings. A refused
/// restore preserves the provider's error and can retry the same bytes.
#[test]
fn independent_provider_on_execution_and_restore() {
    let options = CompileOptions::default();
    let setup = run(compile(
        &Local,
        r"
        let f = [];
        for (let i = 0; i < 3; ++i) f[i] = () => ++i;
        let alias = f[2];
        alias()
    ",
        options,
        &Policy::default(),
    ))
    .unwrap();
    let resume = run(compile(
        &Local,
        "alias === f[2] && f[0]() === 1 && alias() === 4 && f[2]() === 5",
        options,
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.0.storage.deny(true);
        assert!(matches!(
            run(Realm::new(&host, &policy).execute(&setup)),
            Err(ExecutionError::Fault(Fault::Host(Failure::ScopeStorage(_))))
        ));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            assert_eq!(run(original.execute(&setup)).unwrap(), Value::Number(3.0));
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            let host = Services::default();
            host.0.storage.deny(true);
            assert!(matches!(
                run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Host(Failure::ScopeStorage(_))))
            ));
            assert_eq!(host.0.selections.load(Relaxed), 1);
            host.0.storage.deny(false);
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(host.0.selections.load(Relaxed), 2);
            assert_eq!(
                run(restored.execute(&resume)).unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(
                run(original.execute(&resume)).unwrap(),
                Value::Boolean(true)
            );
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = original.snapshot(&mut left).unwrap();
            let b = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}
