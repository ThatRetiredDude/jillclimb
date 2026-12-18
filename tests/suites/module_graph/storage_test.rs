//! Admission, suspension and rollback at the public module loader boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::{Future, poll_fn};
use std::io;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, Fault, FuelPump,
    FuelState, Goal, Host, Limit, ModuleError, ModuleKey, ModuleLoader, ModuleRequest,
    ModuleResolution, ModuleSlot, Policy, Program, PumpError, Realm, Request, Resource,
    SnapshotError, Value, compile,
};
use jillclimb_host::{Local, RealmSlot, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            jillclimb_host::storage(count).map_err(io::Error::other)
        }
    };
}

const ROOT: ModuleKey = ModuleKey(0);

#[derive(Default)]
struct Loader {
    pump: FuelPump<RealmSlot<FuelState>>,
    pause: Mutex<Option<(Boundary, Action)>>,
    visits: AtomicUsize,
    cancelled: AtomicBool,
    live: Arc<AtomicBool>,
}

impl Loader {
    async fn enter(&self, boundary: Boundary) -> io::Result<Action> {
        self.visits.fetch_add(1, Relaxed);
        let pause = self
            .pause
            .lock()
            .unwrap()
            .take_if(|(target, _)| *target == boundary);
        let Some((_, action)) = pause else {
            return Ok(Action::Resume);
        };
        let mut first = true;
        poll_fn(|cx| {
            assert!(!self.cancelled.load(Relaxed), "cancelled request polled");
            if first {
                first = false;
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if action == Action::CancelReady {
            self.cancelled.store(true, Relaxed);
            return Ok(Action::Resume);
        }
        if action == Action::Refuse {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(action)
    }
}

impl Host for Loader {
    type Error = io::Error;

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl ExtensionHost for Loader {}

jillclimb_host::implement_storage!(Loader => storage);

impl ModuleLoader for Loader {
    type Error = io::Error;
    type ModuleBuffer = Scratch;

    async fn module_buffer(&self, count: usize) -> io::Result<Scratch> {
        let slots = jillclimb_host::storage(count).map_err(io::Error::other)?;
        assert!(!self.live.swap(true, Relaxed));
        let mut scratch = Scratch {
            slots,
            other: None,
            live: Arc::clone(&self.live),
        };
        match self.enter(Boundary::Buffer).await? {
            Action::Short => {
                scratch.slots.pop().unwrap();
            }
            Action::Long => {
                scratch.slots.try_reserve(1).map_err(io::Error::other)?;
                scratch.slots.push(ModuleSlot::default());
            }
            Action::Disjoint => {
                scratch.other = Some(jillclimb_host::storage(count).map_err(io::Error::other)?);
            }
            Action::Resume => {}
            _ => panic!("unexpected scratch response"),
        }
        Ok(scratch)
    }

    async fn resolve(
        &self,
        from: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> io::Result<ModuleResolution> {
        match self.enter(Boundary::Resolve(from)).await? {
            Action::Deny => Ok(ModuleResolution::Denied),
            Action::Reject => Ok(ModuleResolution::Rejected(ErrorKind::Syntax)),
            Action::Outside => Ok(ModuleResolution::Module(ModuleKey(u32::MAX))),
            Action::Resume => {
                assert_eq!(request.attributes(), 0);
                let key = from.0 + 1;
                assert!(
                    request
                        .specifier()
                        .unwrap()
                        .eq(key.to_string().encode_utf16())
                );
                Ok(ModuleResolution::Module(ModuleKey(key)))
            }
            _ => panic!("unexpected resolver response"),
        }
    }
}

struct RefusingResolver<'a>(&'a Loader);

impl ModuleLoader for RefusingResolver<'_> {
    type Error = io::Error;
    type ModuleBuffer = Scratch;

    async fn module_buffer(&self, count: usize) -> io::Result<Scratch> {
        self.0.module_buffer(count).await
    }

    fn resolve(
        &self,
        _: ModuleKey,
        _: ModuleRequest<'_>,
    ) -> impl Future<Output = io::Result<ModuleResolution>> + Send {
        Refusal(self.0)
    }
}

struct Refusal<'a>(&'a Loader);

impl Future for Refusal<'_> {
    type Output = io::Result<ModuleResolution>;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        assert!(self.0.live.load(Relaxed));
        assert!(!self.0.cancelled.load(Relaxed));
        Poll::Ready(Err(io::ErrorKind::PermissionDenied.into()))
    }
}

impl Drop for Refusal<'_> {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Relaxed);
    }
}

struct Scratch {
    slots: Vec<ModuleSlot>,
    other: Option<Vec<ModuleSlot>>,
    live: Arc<AtomicBool>,
}

impl AsRef<[ModuleSlot]> for Scratch {
    fn as_ref(&self) -> &[ModuleSlot] {
        &self.slots
    }
}

impl AsMut<[ModuleSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [ModuleSlot] {
        self.other.as_mut().unwrap_or(&mut self.slots)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.live.swap(false, Relaxed));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Buffer,
    Resolve(ModuleKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Resume,
    Drop,
    Cancel,
    CancelReady,
    Refuse,
    Short,
    Long,
    Disjoint,
    Deny,
    Reject,
    Outside,
}

impl Action {
    fn check(self, result: Result<Value, ModuleError<io::Error>>) {
        match result {
            Ok(Value::Undefined) => assert_eq!(self, Self::Resume),
            Err(ModuleError::Link(ErrorKind::Syntax)) => assert_eq!(self, Self::Reject),
            Err(ModuleError::Execution(ExecutionError::Fault(error))) => match error {
                Fault::Capacity => {
                    assert!(matches!(self, Self::Short | Self::Long | Self::Disjoint))
                }
                Fault::Host(error) => {
                    assert_eq!(self, Self::Refuse);
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                }
                Fault::MissingCapability(Capability::ModuleLoader) => {
                    assert_eq!(self, Self::Deny)
                }
                Fault::InvalidState => assert_eq!(self, Self::Outside),
                Fault::Cancelled => assert!(matches!(self, Self::Cancel | Self::CancelReady)),
                other => panic!("{self:?} {other:?}"),
            },
            other => panic!("{self:?} {other:?}"),
        }
    }
}

fn registry() -> [Program<Vec<u8>>; 3] {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    [
        include_str!("storage_cases/registry.js"),
        include_str!("storage_cases/registry_2.js"),
        include_str!("storage_cases/registry_3.js"),
    ]
    .map(|text| run(compile(&Local, text, options, &Policy::default())).unwrap())
}

fn script(realm: &Realm<'_, Loader>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap()
}

fn trial(programs: &[Program<Vec<u8>>], policy: &Policy, boundary: Boundary, action: Action) {
    let host = Loader::default();
    let realm = Realm::new(&host, policy);
    run(realm.execute_module(ROOT, programs, &host)).unwrap();
    assert_eq!(host.visits.load(Relaxed), 3);
    assert_eq!(
        script(&realm, include_str!("storage_cases/trial.js")),
        Value::Number(41.0)
    );
    let mut original = Output::new(Encoding::Fixed);
    let before = realm.snapshot(&mut original).unwrap();
    *host.pause.lock().unwrap() = Some((boundary, action));
    {
        let mut operation = pin!(realm.execute_module(ROOT, programs, &host));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(operation.as_mut().poll(&mut cx).is_pending());
        assert!(host.live.load(Relaxed));
        let visits = host.visits.load(Relaxed);
        assert!(matches!(
            realm.snapshot(&mut Output::new(Encoding::Fixed)),
            Err(SnapshotError::Busy)
        ));
        assert!(matches!(
            run(realm.execute_module(ROOT, programs, &host)),
            Err(ModuleError::Execution(ExecutionError::Busy))
        ));
        assert_eq!(host.visits.load(Relaxed), visits);
        if action != Action::Drop {
            host.cancelled.store(action == Action::Cancel, Relaxed);
            let Poll::Ready(result) = operation.as_mut().poll(&mut cx) else {
                panic!("loader suspended twice")
            };
            action.check(result);
        }
    }
    assert!(!host.live.load(Relaxed));
    if matches!(action, Action::Cancel | Action::CancelReady) {
        host.cancelled.store(false, Relaxed);
        assert!(matches!(
            run(realm.execute_module(ROOT, programs, &host)),
            Err(ModuleError::Execution(ExecutionError::Fault(
                Fault::Cancelled
            )))
        ));
        // Recovery requires the embedder to authorize a distinct instance.
        let fresh = run(Realm::restore(
            &host,
            policy,
            &before,
            &mut original.input(),
        ))
        .unwrap();
        assert_eq!(
            script(&fresh, include_str!("storage_cases/trial_2.js")),
            Value::Number(41.0)
        );
        run(fresh.execute_module(ROOT, programs, &host)).unwrap();
        assert_eq!(
            script(&fresh, include_str!("storage_cases/trial_3.js")),
            Value::Number(1.0)
        );
    } else {
        if action != Action::Resume {
            let mut current = Output::new(Encoding::Fixed);
            let after = realm.snapshot(&mut current).unwrap();
            assert!(
                original.bytes() == current.bytes(),
                "{boundary:?} {action:?}"
            );
            assert!(after.budget().used(Resource::Fuel) > before.budget().used(Resource::Fuel));
            for resource in [Resource::Modules, Resource::MemoryBytes] {
                assert_eq!(
                    after.budget().used(resource),
                    before.budget().used(resource)
                );
            }
            run(realm.execute_module(ROOT, programs, &host)).unwrap();
        }
        assert_eq!(
            script(&realm, include_str!("storage_cases/trial_4.js")),
            Value::Number(4142.0)
        );
    }
    assert!(!host.live.load(Relaxed));
}

/// Abandoning a suspended request releases its scratch and preserves older
/// imports. Cancellation latches, and clean retries pay for the work done.
#[test]
fn suspended_requests() {
    let programs = registry();
    let common = [
        Action::Refuse,
        Action::Drop,
        Action::Cancel,
        Action::CancelReady,
        Action::Resume,
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        for boundary in [
            Boundary::Buffer,
            Boundary::Resolve(ROOT),
            Boundary::Resolve(ModuleKey(1)),
        ] {
            let specific = match boundary {
                Boundary::Buffer => [Action::Short, Action::Long, Action::Disjoint],
                Boundary::Resolve(_) => [Action::Deny, Action::Reject, Action::Outside],
            };
            for action in common.into_iter().chain(specific) {
                trial(&programs, &policy, boundary, action);
            }
        }
    }
}

/// Cleanup after resolution preserves the loader's first typed refusal,
/// releases live scratch and latches cancellation for all later requests.
#[test]
fn cancellation_after_resolution_refusal() {
    let programs = registry();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Loader::default();
        let realm = Realm::new(&host, &policy);
        let resolver = RefusingResolver(&host);
        Action::Refuse.check(run(realm.execute_module(ROOT, &programs, &resolver)));
        assert!(!host.live.load(Relaxed));
        assert!(host.cancelled.swap(false, Relaxed));
        Action::Cancel.check(run(realm.execute_module(ROOT, &programs, &host)));
        assert_eq!(host.visits.load(Relaxed), 1);

        let fresh = Realm::new(&host, &policy);
        run(fresh.execute_module(ROOT, &programs, &host)).unwrap();
        assert_eq!(
            script(
                &fresh,
                include_str!("storage_cases/cancellation_after_resolution_refusal.js")
            ),
            Value::Number(41.0)
        );
        assert!(!host.live.load(Relaxed));
    }
}

/// A loader with no declared keys never sees an attributed dependency.
/// A nested rejection releases graph scratch and permits a clean retry.
#[test]
fn default_attribute_set_is_empty() {
    let mut programs = registry();
    programs[1] = run(compile(
        &Local,
        include_str!("storage_cases/default_attribute_set_is_empty.js"),
        programs[1].options(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Loader::default();
        let realm = Realm::new(&host, &policy);
        assert!(matches!(
            run(realm.execute_module(ROOT, &programs, &host)),
            Err(ModuleError::Link(ErrorKind::Syntax))
        ));
        assert_eq!(host.visits.load(Relaxed), 2);
        assert!(!host.live.load(Relaxed));
        let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        for resource in [Resource::MemoryBytes, Resource::Modules] {
            assert_eq!(saved.budget().used(resource), 0);
        }
        run(realm.execute_module(ROOT, &registry(), &host)).unwrap();
        assert_eq!(
            script(
                &realm,
                include_str!("storage_cases/default_attribute_set_is_empty_2.js")
            ),
            Value::Number(41.0)
        );
    }
}

/// Minimum memory grants admit the graph table and each borrowed module
/// separately. Resuming preserves the active dependency and never repeats a load.
#[test]
fn grant_each_reachable_program() {
    let programs = registry();
    let host = Loader::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    let mut task = pin!(realm.execute_module(ROOT, &programs, &host));
    assert!(poll(task.as_mut()).is_pending());
    let table = host.pump.request().unwrap();
    assert_eq!(table.request().resource, Resource::MemoryBytes);
    assert_eq!(host.visits.load(Relaxed), 0);
    table.grant(table.request().minimum).unwrap();
    for (i, program) in programs.iter().enumerate() {
        assert!(poll(task.as_mut()).is_pending());
        let code = host.pump.request().unwrap();
        assert_eq!(code.request().resource, Resource::MemoryBytes);
        assert_eq!(code.request().minimum.get(), program.byte_len());
        assert!(host.live.load(Relaxed));
        assert_eq!(host.visits.load(Relaxed), i + 1);
        code.grant(code.request().minimum).unwrap();
    }
    assert!(poll(task.as_mut()).is_pending());
    let heap = host.pump.request().unwrap();
    assert_eq!(heap.request().resource, Resource::MemoryBytes);
    heap.grant(NonZeroUsize::new(8 * 1024 * 1024).unwrap())
        .unwrap();
    assert_eq!(run(task).unwrap(), Value::Undefined);
    assert_eq!(host.visits.load(Relaxed), 3);
    assert!(!host.live.load(Relaxed));
    assert_eq!(
        script(
            &realm,
            include_str!("storage_cases/default_attribute_set_is_empty_2.js")
        ),
        Value::Number(41.0)
    );
}

/// A late missing export must not let the linker scan every name on credit.
/// Single-step validation preserves the resolver's grant and releases scratch.
#[test]
fn named_imports_suspend_during_validation() {
    let names = (0..32)
        .map(|i| format!("shared_prefix_{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let programs = [
        format!(
            include_str!("storage_cases/named_imports_suspend_during_validation.js.in"),
            names = names
        ),
        format!(
            include_str!("storage_cases/named_imports_suspend_during_validation_2.js.in"),
            names = names
        ),
    ]
    .map(|text| {
        let options = CompileOptions {
            goal: Goal::Module,
            strict: false,
        };
        run(compile(&Local, &text, options, &Policy::default())).unwrap()
    });
    let host = Loader::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    let mut task = pin!(realm.execute_module(ROOT, &programs, &host));
    loop {
        if let Poll::Ready(result) = poll(task.as_mut()) {
            assert!(matches!(result, Err(ModuleError::Link(ErrorKind::Syntax))));
            break;
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource, Resource::Fuel);
        if host.visits.load(Relaxed) == 2 {
            assert_eq!(request.minimum.get(), 1, "linker ran past its last grant");
        }
        ticket.grant(request.minimum).unwrap();
    }
    assert_eq!(host.visits.load(Relaxed), 2);
    assert!(!host.live.load(Relaxed));
    for resource in [Resource::MemoryBytes, Resource::Modules] {
        assert_eq!(realm.used(resource).unwrap(), 0);
    }
}

/// A zero allowance parks or rejects the turn before invoking either service.
#[test]
fn zero_limits() {
    let programs = registry();
    let host = Loader::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for resource in [
            Resource::VerifyWork,
            Resource::Fuel,
            Resource::Modules,
            Resource::MemoryBytes,
        ] {
            let mut restricted = policy.clone();
            restricted.set(resource, Limit::Finite(0));
            let realm = Realm::new(&host, &restricted);
            if matches!(resource, Resource::Fuel | Resource::MemoryBytes) {
                assert!(
                    jillclimb_host::poll(realm.execute_module(ROOT, &programs, &host)).is_pending()
                );
            } else {
                assert!(matches!(
                    run(realm.execute_module(ROOT, &programs, &host)),
                    Err(ModuleError::Execution(ExecutionError::Fault(Fault::Exhausted(r)))) if r == resource
                ));
            }
            assert_eq!(host.visits.load(Relaxed), 0);
        }
    }
}
