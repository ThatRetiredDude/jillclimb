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
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, Fault, FuelPump, Goal,
    Host, Limit, ModuleError, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot,
    Policy, Program, PumpError, Realm, Request, Resource, SnapshotError, Value, compile,
};
use jillclimb_environment::Environments;
use jillclimb_heap::Heap;
use jillclimb_host::{Local, RealmFuel, poll, run};
use jillclimb_module_graph::Graph;
use jillclimb_policy::Budget;
use jillclimb_programs::Programs;
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_table::Table;

macro_rules! storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            jillclimb_host::storage(count).map_err(io::Error::other)
        }
    };
}

const NAMED_IMPORTS: [&str; 3] = [
    include_str!("storage_cases/file.js"),
    include_str!("storage_cases/file_2.js"),
    include_str!("storage_cases/file_3.js"),
];

const ROOT: ModuleKey = ModuleKey(0);

#[derive(Default)]
struct Loader {
    indexed: bool,
    replay_reads: bool,
    replay: Option<Arc<Mutex<Vec<ModuleSlot>>>>,
    pump: FuelPump<RealmFuel>,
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
            replay: self.replay.clone(),
            slots,
            other: None,
            previous: self
                .replay
                .as_ref()
                .filter(|_| self.replay_reads)
                .map(|saved| saved.lock().unwrap().clone())
                .filter(|prior| !prior.is_empty()),
            coherent_once: false,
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
            action @ (Action::Disjoint | Action::LateDisjoint) => {
                scratch.coherent_once = action == Action::LateDisjoint;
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
                let key = if self.indexed {
                    String::from_utf16(&request.specifier().unwrap().collect::<Vec<_>>())
                        .unwrap()
                        .parse()
                        .unwrap()
                } else {
                    from.0 + 1
                };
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
    previous: Option<Vec<ModuleSlot>>,
    replay: Option<Arc<Mutex<Vec<ModuleSlot>>>>,
    slots: Vec<ModuleSlot>,
    other: Option<Vec<ModuleSlot>>,
    coherent_once: bool,
    live: Arc<AtomicBool>,
}

impl AsRef<[ModuleSlot]> for Scratch {
    fn as_ref(&self) -> &[ModuleSlot] {
        if let Some(previous) = &self.previous
            && self
                .slots
                .first()
                .and_then(jillclimb_table::instance)
                .is_some()
        {
            return previous;
        }
        &self.slots
    }
}

impl AsMut<[ModuleSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [ModuleSlot] {
        if let Some(replay) = &self.replay {
            let saved = replay.lock().unwrap();
            if self.previous.is_none() && !saved.is_empty() {
                self.slots.copy_from_slice(&saved);
            }
        }
        if std::mem::take(&mut self.coherent_once) {
            return &mut self.slots;
        }
        self.other.as_mut().unwrap_or(&mut self.slots)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(replay) = &self.replay {
            *replay.lock().unwrap() = std::mem::take(&mut self.slots);
        }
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
    LateDisjoint,
    Deny,
    Reject,
    Outside,
}

impl Action {
    fn check(self, result: Result<Value, ModuleError<io::Error>>) {
        match result {
            Ok(Value::Undefined) => assert_eq!(self, Self::Resume),
            Err(ModuleError::Link(failure))
                if failure.reason() == jillclimb::LinkReason::Rejected(ErrorKind::Syntax) =>
            {
                assert_eq!(self, Self::Reject)
            }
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
                Fault::InvalidState => assert!(matches!(self, Self::Outside | Self::LateDisjoint)),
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

/// Redirecting writes after storage admission cannot substitute the module
/// graph or strand its reservation. The previous globals survive a retry.
#[test]
fn redirect_after_admission() {
    trial(
        &registry(),
        &Policy::default(),
        Boundary::Buffer,
        Action::LateDisjoint,
    );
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
            Err(ModuleError::Link(failure)) if matches!(failure.reason(), jillclimb::LinkReason::UnsupportedAttribute(_))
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
    assert_eq!(table.request().resource(), Resource::MemoryBytes);
    assert_eq!(host.visits.load(Relaxed), 0);
    table.grant_minimum().unwrap();
    for (i, program) in programs.iter().enumerate() {
        assert!(poll(task.as_mut()).is_pending());
        let code = host.pump.request().unwrap();
        assert_eq!(code.request().resource(), Resource::MemoryBytes);
        assert_eq!(code.request().minimum().get(), program.byte_len());
        assert!(host.live.load(Relaxed));
        assert_eq!(host.visits.load(Relaxed), i + 1);
        code.grant_minimum().unwrap();
    }
    assert!(poll(task.as_mut()).is_pending());
    let heap = host.pump.request().unwrap();
    assert_eq!(heap.request().resource(), Resource::MemoryBytes);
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
            assert!(
                matches!(result, Err(ModuleError::Link(failure)) if matches!(failure.reason(), jillclimb::LinkReason::MissingExport(_)))
            );
            break;
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource(), Resource::Fuel);
        if host.visits.load(Relaxed) == 2 {
            assert_eq!(request.minimum().get(), 1, "linker ran past its last grant");
        }
        ticket.grant(request.minimum()).unwrap();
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

/// A reused module buffer may contain a copied key-to-code mapping. It
/// must never preapprove the corresponding dependency in a new walk.
#[test]
fn cached_walk_initializes_reused_storage() {
    let sources = registry();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&Local, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&Local, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    slots[1] = slots[0];
    let mut table = run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let child = ModuleKey(1);
    let mut checked = None;
    assert!(matches!(
        run(
            table.dependency(&mut budget, child, code, &programs, |target| {
                checked = Some(target);
                None
            })
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(checked, Some(child));
    assert_eq!(table.node(child).unwrap().cached, None);
    assert_eq!(table.node(ROOT).unwrap().cached, Some(code));
}

/// Replaying an earlier graph on every mutable borrow must not let
/// fresh linking substitute old grant evidence and live bindings.
#[test]
fn fresh_walk_initializes_the_view_it_traverses() {
    fresh_walk(false, NAMED_IMPORTS);
}

/// Readable scratch substituted after linking cannot redirect execution.
#[test]
fn evaluation_uses_the_same_graph_as_linking() {
    fresh_walk(true, NAMED_IMPORTS);
}

/// A graph without lexical exports must not repeat the old guest effects.
#[test]
fn evaluation_runs_the_new_side_effects() {
    fresh_walk(
        true,
        [
            include_str!("cases/rejection_member.js"),
            include_str!("storage_cases/evaluation_runs_the_new_side_effects_2.js"),
            include_str!("storage_cases/evaluation_runs_the_new_side_effects_3.js"),
        ],
    );
}

fn fresh_walk(replay_reads: bool, [entry, first, second]: [&str; 3]) {
    let host = Loader {
        replay_reads,
        replay: Some(Arc::default()),
        ..Loader::default()
    };
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    for (source, expected) in [(first, 41.0), (second, 92.0)] {
        let registry =
            [entry, source].map(|src| run(compile(&Local, src, options, &policy)).unwrap());
        run(realm.execute_module(ROOT, &registry, &host)).unwrap();
        assert_eq!(
            script(&realm, include_str!("storage_cases/fresh_walk.js")),
            Value::Number(expected)
        );
        assert!(!host.live.load(Relaxed));
    }
}

/// An invalid host key must leave the same request unresolved for retry.
#[test]
fn rejected_grant_does_not_advance_or_bind_the_request() {
    let sources = registry();
    let loader = Loader::default();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&loader, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &loader,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let mut memory = budget
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    *loader.pause.lock().unwrap() = Some((Boundary::Resolve(ROOT), Action::Outside));
    let mut walk =
        jillclimb_requests::Traversal::new(ROOT, &mut table, &mut memory, &loader).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut resolving = pin!(walk.resolve_next());
        assert!(resolving.as_mut().poll(&mut cx).is_pending());
        assert!(matches!(
            resolving.as_mut().poll(&mut cx),
            Poll::Ready(Err(jillclimb_table::LinkError::Fault(Fault::InvalidState)))
        ));
    }
    let at = jillclimb_table::Position {
        key: ROOT,
        index: 0,
    };
    assert!(matches!(walk.target(at), Err(Fault::InvalidState)));
    *loader.pause.lock().unwrap() = Some((Boundary::Resolve(ROOT), Action::Drop));
    {
        let mut resolving = pin!(walk.resolve_next());
        assert!(resolving.as_mut().poll(&mut cx).is_pending());
    }
    assert!(matches!(walk.target(at), Err(Fault::InvalidState)));
    let Ok(Some((retry, target))) = run(walk.resolve_next()) else {
        panic!("request was skipped");
    };
    assert_eq!(retry.key, at.key);
    assert_eq!(retry.index, at.index);
    assert_eq!(target, ModuleKey(1));
    assert_eq!(walk.target(at).unwrap(), target);

    // Reused scratch must recheck even this already published edge.
    let root = jillclimb_requests::CachedRoot {
        key: ROOT,
        code,
        sources: &sources,
        loader: &loader,
    };
    let mut checked = None;
    let result = run(root.check(
        &loader,
        &mut memory,
        &mut slots,
        &programs,
        |_, parent, index| {
            checked = Some((parent, index));
            Ok(None)
        },
    ));
    assert!(matches!(
        result,
        Err(jillclimb_table::LinkError::Fault(Fault::InvalidState))
    ));
    assert_eq!(checked, Some((code, at.index)));
}

/// A rejected loader key must never become an edge in returned scratch.
/// Reusing that buffer on retry still resolves the original request.
#[test]
fn bad_key_is_never_published() {
    let saved = Arc::default();
    let host = Loader {
        replay: Some(Arc::clone(&saved)),
        pause: Mutex::new(Some((Boundary::Resolve(ROOT), Action::Outside))),
        ..Loader::default()
    };
    let programs = registry();
    let realm = Realm::new(&host, &Policy::default());
    {
        let mut task = pin!(realm.execute_module(ROOT, &programs, &host));
        assert!(poll(task.as_mut()).is_pending());
        Action::Outside.check(run(task));
    }
    assert_eq!(
        jillclimb_table::dependency(&saved.lock().unwrap(), ROOT, 0),
        None
    );
    run(realm.execute_module(ROOT, &programs, &host)).unwrap();
    assert_eq!(
        script(
            &realm,
            include_str!("storage_cases/default_attribute_set_is_empty_2.js")
        ),
        Value::Number(41.0)
    );
}

/// Equal live bytes on another meter do not pay for this linked graph.
#[test]
fn refund_link_storage_only_to_its_payer() {
    let loader = Loader::default();
    let mut payer = Budget::new(&Policy::default());
    let mut other = Budget::new(&Policy::default());
    let source = run(compile(
        &Local,
        include_str!("storage_cases/refund_link_storage_only_to_its_payer.js"),
        CompileOptions {
            goal: Goal::Module,
            strict: false,
        },
        &Policy::default(),
    ))
    .unwrap();
    let sources = [source];
    let mut programs = Programs::new();
    let mut environments = Environments::<Loader>::new();
    let mut heap = Heap::new();
    let mut storage = jillclimb_module_graph::Scratch::empty();
    let heap: &mut Heap<Loader> = &mut heap;
    let result = run(Graph::Entry(ROOT, &sources, &loader).link(
        &loader,
        &mut payer,
        &mut environments,
        &mut programs,
        &mut storage,
        async move |_| Ok(heap),
    ));
    let Ok(mut evaluation) = result else {
        panic!("module failed to link");
    };
    assert!(loader.live.load(Relaxed));
    let used = payer.used(Resource::MemoryBytes);
    let bytes = Table::capacity(&loader, &mut payer, &sources).unwrap() * size_of::<ModuleSlot>();
    other.charge(&loader, Resource::MemoryBytes, used).unwrap();
    assert!(matches!(
        evaluation.next_module(&loader, &mut other),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), 0);
    assert_eq!(
        evaluation
            .next_module(&loader, &mut payer)
            .unwrap()
            .unwrap()
            .0,
        ROOT
    );
    assert!(matches!(
        storage.finish::<io::Error>(&mut other),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::MemoryBytes), used);
    assert_eq!(payer.used(Resource::MemoryBytes), used);
    assert!(loader.live.load(Relaxed));
    storage.finish::<io::Error>(&mut payer).unwrap();
    assert!(!loader.live.load(Relaxed));
    assert_eq!(payer.used(Resource::MemoryBytes), used - bytes);
    storage.finish::<io::Error>(&mut payer).unwrap();
    assert_eq!(payer.used(Resource::MemoryBytes), used - bytes);
}

/// Cancellation after admission leaves the original request unresolved and latches the stop.
#[test]
fn cancellation_before_grant_preserves_the_request() {
    let sources = registry();
    let loader = Loader::default();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&loader, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &loader,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let mut payment = budget
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    let mut walk = jillclimb_table::Walk::new(ROOT, &mut table, &mut payment).unwrap();
    let (at, _) = run(walk.pending()).unwrap().unwrap();
    let (retry, pending) = run(walk.pending()).unwrap().unwrap();
    assert_eq!(retry.index, at.index);
    loader.cancelled.store(true, Relaxed);
    assert!(matches!(pending.grant(ModuleKey(1)), Err(Fault::Cancelled)));
    loader.cancelled.store(false, Relaxed);
    assert!(matches!(run(walk.pending()), Err(Fault::Cancelled)));
    assert!(matches!(walk.first(), Err(Fault::InvalidState)));
    assert!(matches!(payment.check(&loader), Err(Fault::Cancelled)));
    assert!(matches!(table.target(at), Err(Fault::InvalidState)));

    // A latched stop also forbids naming an unresolved scope.
    assert!(matches!(
        table.identify(&mut payment, ROOT, jillclimb::ModuleIdentity(1)),
        Err(Fault::Cancelled)
    ));
    assert!(table.node(ROOT).unwrap().identity().is_none());

    // Clearing the host flag cannot let a second payer publish the rejected edge.
    let mut peer = Budget::new(&Policy::default());
    let mut memory = peer
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    assert!(matches!(
        jillclimb_requests::Traversal::new(ROOT, &mut table, &mut memory, &loader),
        Err(Fault::InvalidState)
    ));
    assert_eq!(memory.used(Resource::Fuel), 0);
    assert_eq!(loader.visits.load(Relaxed), 0);
    assert!(matches!(table.target(at), Err(Fault::InvalidState)));
    // Even a known cache mapping cannot authorize an unrelated meter.
    assert!(matches!(
        run(table.dependency(&mut memory, ROOT, code, &programs, |_| None)),
        Err(Fault::InvalidState)
    ));
}

/// A cached revisit must reject a peer reservation before charging or closing
/// the root. The registered payer can still complete the same walk.
#[test]
fn revisit_needs_the_original_meter() {
    let [_, _, standalone] = registry();
    let sources = [standalone];
    let loader = Loader::default();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&loader, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &loader,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let mut peer = Budget::new(&Policy::permissive());
    let mut foreign = peer
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    let wrong = run(jillclimb_requests::revisit(&mut table, &mut foreign, ROOT));
    assert!(
        matches!(wrong, Err(Fault::InvalidState)),
        "{wrong:?} after {} units",
        foreign.used(Resource::Fuel)
    );
    // Export resolution cannot spend the peer's fuel or publish a name.
    let name = (0..table.node(ROOT).unwrap().entries)
        .find_map(|index| {
            table
                .exported(jillclimb_table::Position { key: ROOT, index })
                .unwrap()
        })
        .unwrap();
    assert!(matches!(
        run(table.names(&mut foreign, ROOT)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(table.resolve(&mut foreign, ROOT, name)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(jillclimb_table::validate(&mut table, &mut foreign, ROOT)),
        Err(jillclimb_table::LinkError::Fault(Fault::InvalidState))
    ));
    assert_eq!(foreign.used(Resource::Fuel), 0);
    assert!(!table.node(ROOT).unwrap().active);
    let mut paid = budget
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    assert_eq!(
        run(jillclimb_requests::revisit(&mut table, &mut paid, ROOT)).unwrap(),
        ROOT
    );
    assert!(paid.used(Resource::Fuel) > 0);
    assert_eq!(loader.visits.load(Relaxed), 0);
}

/// Revalidating the same re-export must follow the redirect on every pass.
#[test]
fn revalidation_does_not_skip_indirect_exports() {
    validate_twice(&registry(), false);
}

/// A retry must still reject conflicting stars after marking the indirect path.
#[test]
fn revalidation_does_not_hide_ambiguous_exports() {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let sources = [
        include_str!("storage_cases/revalidation_does_not_hide_ambiguous_exports.js"),
        include_str!("cases/invalid_exports_10.js"),
        include_str!("storage_cases/revalidation_does_not_hide_ambiguous_exports_3.js"),
        include_str!("storage_cases/revalidation_does_not_hide_ambiguous_exports_4.js"),
    ]
    .map(|source| run(compile(&Local, source, options, &Policy::default())).unwrap());
    validate_twice(&sources, true);
}

fn validate_twice(sources: &[Program<Vec<u8>>], ambiguous: bool) {
    let loader = Loader {
        indexed: true,
        ..Loader::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&loader, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&loader, &mut budget, sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &loader,
        &mut budget,
        sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let mut memory = budget
        .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
        .unwrap();
    let mut walk =
        jillclimb_requests::Traversal::new(ROOT, &mut table, &mut memory, &loader).unwrap();
    loop {
        match run(walk.resolve_next()) {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => panic!("loading failed"),
        }
    }
    let first = walk.first().unwrap();
    let mut cost = None;
    for _ in 0..2 {
        let before = memory.used(Resource::Fuel);
        let result = run(jillclimb_table::validate(&mut table, &mut memory, first));
        let used = memory.used(Resource::Fuel) - before;
        assert_eq!(*cost.get_or_insert(used), used);
        if ambiguous {
            assert!(matches!(
                result,
                Err(jillclimb_table::LinkError::Guest(failure)) if matches!(failure.reason(), jillclimb::LinkReason::AmbiguousExport(_))
            ));
        } else {
            assert!(result.is_ok());
        }
    }
}

/// Installed scopes cannot be replaced or paired with an ordinary object
/// when a shared module is admitted from host storage.
#[test]
fn reuse_requires_the_installed_programs_namespace() {
    let sources = [
        include_str!("storage_cases/reuse_requires_the_installed_programs_namespace.js"),
        include_str!("storage_cases/reuse_requires_the_installed_programs_namespace_2.js"),
    ]
    .map(|source| {
        run(compile(
            &Local,
            source,
            CompileOptions {
                goal: Goal::Module,
                strict: false,
            },
            &Policy::default(),
        ))
        .unwrap()
    });
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut env = Environments::<Local>::new();
    let code = run(programs.retain(&Local, &mut budget, &sources[0])).unwrap();
    let capacity = Table::capacity(&Local, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    run(table.instantiate(&mut budget, &mut heap, &mut env, &mut programs, ROOT)).unwrap();
    let code = table.node(ROOT).unwrap().instance().unwrap().code();
    assert!(matches!(
        run(table.instantiate(&mut budget, &mut heap, &mut env, &mut programs, ROOT)),
        Err(Fault::InvalidState)
    ));
    // Even a heap funded by the same account cannot supply the namespace
    // for this scope. Reject before publishing a shell or spending credit.
    let mut other_heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut pending = None;
    let bytes = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        run(table.shell(&mut budget, &mut other_heap, &env, ROOT, &mut pending)),
        Err(Fault::InvalidState)
    ));
    assert!(pending.is_none());
    assert!(table.node(ROOT).unwrap().namespace().is_none());
    // Installing the next module cannot split one graph across two realms.
    let child = ModuleKey(1);
    assert!(matches!(
        run(table.instantiate(
            &mut budget,
            &mut other_heap,
            &mut Environments::<Local>::new(),
            &mut Programs::new(),
            child
        )),
        Err(Fault::InvalidState)
    ));
    assert!(table.node(child).unwrap().instance().is_none());
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    run(table.instantiate(&mut budget, &mut heap, &mut env, &mut programs, child)).unwrap();
    run(table.shell(&mut budget, &mut heap, &env, ROOT, &mut pending)).unwrap();
    assert_eq!(pending, Some(ROOT));
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let fake = heap
        .create_object(
            &Local,
            &mut budget,
            jillclimb_heap::ObjectKind::Ordinary,
            None,
        )
        .unwrap();
    let id = jillclimb::ModuleIdentity(1);
    // An installed anonymous scope cannot acquire an identity after lookup.
    assert!(matches!(
        table.identify(&mut budget, ROOT, id),
        Err(Fault::InvalidState)
    ));
    programs.share(&Local, &mut budget, code, id, fake).unwrap();
    let mut table = run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    // A foreign payer cannot name the module and a traversal reset cannot
    // turn a rejected cache entry into an unshared fresh installation.
    let mut other = Budget::new(&Policy::default());
    assert!(matches!(
        table.identify(&mut other, ROOT, id),
        Err(Fault::InvalidState)
    ));
    table.identify(&mut budget, ROOT, id).unwrap();
    assert!(matches!(
        table.reset_evaluation(&mut budget, ROOT),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        table.identify(&mut budget, ROOT, jillclimb::ModuleIdentity(2)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(table.instantiate(&mut budget, &mut heap, &mut env, &mut programs, ROOT)),
        Err(Fault::InvalidState)
    ));
    assert!(table.node(ROOT).unwrap().instance().is_none());
}

/// A new loader cannot skip a dependency by reusing an abandoned walk's marks.
#[test]
fn partial_traversal_cannot_supply_a_fresh_order() {
    let sources = registry();
    let loader = Loader {
        indexed: true,
        ..Loader::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    for abort in [true, false] {
        let memory = budget
            .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
            .unwrap();
        let result = run(jillclimb_table::Retained::link(
            &loader,
            memory,
            &sources,
            &mut slots,
            async |mut table, mut memory| {
                let root = if abort { ModuleKey(1) } else { ROOT };
                let mut walk =
                    jillclimb_requests::Traversal::new(root, &mut table, &mut memory, &loader)?;
                if abort {
                    assert_eq!(walk.resolve_next().await?.unwrap().1, ModuleKey(2));
                    assert!(matches!(walk.first(), Err(Fault::InvalidState)));
                    let fuel = memory.used(Resource::Fuel);
                    assert!(matches!(
                        jillclimb_requests::Traversal::new(ROOT, &mut table, &mut memory, &loader),
                        Err(Fault::InvalidState)
                    ));
                    assert!(matches!(
                        jillclimb_requests::revisit(&mut table, &mut memory, ROOT).await,
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(memory.used(Resource::Fuel), fuel);
                } else {
                    // Fresh scratch rechecks the abandoned grant, then reuses the duplicate.
                    assert_eq!(walk.resolve_next().await?.unwrap().1, ModuleKey(1));
                    assert_eq!(walk.resolve_next().await?.unwrap().1, ModuleKey(2));
                    assert_eq!(walk.resolve_next().await?.unwrap().1, ModuleKey(1));
                    assert!(walk.resolve_next().await?.is_none());
                    assert_eq!(walk.first()?, ModuleKey(2));
                    assert_eq!(table.node(ModuleKey(2))?.linked_next, Some(ModuleKey(1)));
                }
                Ok(())
            },
        ));
        assert!(result.is_ok());
    }
}

/// A dropped wait cannot count a module twice or omit the closing root.
#[test]
fn dropped_walk_steps_preserve_the_cycle_and_cost() {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let sources = [
        include_str!("cases/rejection_member.js"),
        include_str!("cases/rejection_back_edge.js"),
    ]
    .map(|text| run(compile(&Local, text, options, &Policy::default())).unwrap());
    let mut cost = None;
    for (admit, cut) in [(false, 0), (true, 0), (false, 1), (false, sources.len())] {
        let loader = Loader {
            indexed: true,
            ..Loader::default()
        };
        let mut policy = Policy::default();
        policy.set(Resource::Modules, Limit::Finite(sources.len()));
        if admit {
            policy.set(Resource::MemoryBytes, Limit::Finite(sources[0].byte_len()));
        }
        if let Some(total) = cost {
            policy.set(Resource::Fuel, Limit::Finite(total - cut));
        }
        let mut budget = Budget::new(&policy);
        budget.start_execution();
        let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
        let mut slots = vec![ModuleSlot::default(); capacity];
        let memory = budget
            .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
            .unwrap();
        let result = run(jillclimb_table::Retained::link(
            &loader,
            memory,
            &sources,
            &mut slots,
            async |mut table, mut memory| {
                let mut walk =
                    jillclimb_requests::Traversal::new(ROOT, &mut table, &mut memory, &loader)?;
                assert!(walk.resolve_next().await?.is_some());
                // Parking on the child must not consume a third module slot.
                if admit {
                    assert!(poll(pin!(walk.resolve_next())).is_pending());
                    assert!(loader.pump.request().is_none());
                    let mut retry = pin!(walk.resolve_next());
                    assert!(poll(retry.as_mut()).is_pending());
                    let request = loader.pump.request().unwrap();
                    assert_eq!(request.request().resource(), Resource::MemoryBytes);
                    request.grant_minimum().unwrap();
                    assert!(retry.await?.is_some());
                } else {
                    assert!(walk.resolve_next().await?.is_some());
                }
                // Park before the first or last cycle member is closed.
                if let Some(credit) = NonZeroUsize::new(cut) {
                    assert!(poll(pin!(walk.resolve_next())).is_pending());
                    assert!(loader.pump.request().is_none());
                    let mut retry = pin!(walk.resolve_next());
                    assert!(poll(retry.as_mut()).is_pending(), "root close was skipped");
                    loader.pump.request().unwrap().grant(credit).unwrap();
                    assert!(retry.await?.is_none());
                } else {
                    assert!(walk.resolve_next().await?.is_none());
                }
                let first = walk.first()?;
                assert_eq!(first, ModuleKey(1));
                assert_eq!(table.node(first)?.next, Some(ROOT));
                assert_eq!(table.node(ROOT)?.cycle, Some(ROOT));
                assert_eq!(table.node(first)?.cycle, Some(ROOT));
                Ok(())
            },
        ));
        assert!(result.is_ok());
        let used = budget.used(Resource::Fuel);
        assert_eq!(*cost.get_or_insert(used), used);
    }
}

/// Rejecting a store without module scopes leaves its first heap link available.
#[test]
fn an_empty_scope_index_can_recover_on_another_heap() {
    let source = run(compile(
        &Local,
        include_str!("storage_cases/reuse_requires_the_installed_programs_namespace.js"),
        CompileOptions {
            goal: Goal::Module,
            strict: false,
        },
        &Policy::default(),
    ))
    .unwrap();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&Local, &mut budget, &source)).unwrap();
    let mut heap = Heap::new();
    programs.link_heap(&budget, &mut heap).unwrap();
    let mut env = Environments::<Local>::new();
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        jillclimb_module_graph::ModuleStores::link(&budget, &programs, &mut heap, &mut env),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    let mut peer = Heap::new();
    programs.link_heap(&budget, &mut peer).unwrap();
    env.link_module_heap(&budget, peer.scope_owner(&budget).unwrap())
        .unwrap();

    // A rejected first installation must neither retain an image nor bind
    // the fresh heap to a registry from another scope index.
    let mut fresh = Heap::new();
    let sources = [source];
    let capacity = Table::capacity(&Local, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let resources = [Resource::Fuel, Resource::Modules, Resource::MemoryBytes];
    let before = resources.map(|r| budget.used(r));
    assert!(matches!(
        run(table.instantiate(&mut budget, &mut fresh, &mut env, &mut programs, ROOT)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(resources.map(|r| budget.used(r)), before);
    let mut other = Programs::new();
    run(other.retain(&Local, &mut budget, &sources[0])).unwrap();
    other.link_heap(&budget, &mut fresh).unwrap();

    // Even with an unassigned index, the existing registry alone must
    // reject a duplicate image before any charge or first heap link.
    let mut vacant = Environments::<Local>::new();
    let before = resources.map(|r| budget.used(r));
    assert!(matches!(
        run(table.instantiate(&mut budget, &mut fresh, &mut vacant, &mut programs, ROOT)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(resources.map(|r| budget.used(r)), before);
    vacant
        .link_module_heap(&budget, heap.scope_owner(&budget).unwrap())
        .unwrap();
    run(table.instantiate(&mut budget, &mut peer, &mut env, &mut programs, ROOT)).unwrap();
}

/// A registry with cached import.meta cannot start a graph on a second heap.
#[test]
fn cached_meta_rejects_installation_before_retention() {
    check_module_owner(true);
    check_module_owner(false);
}

fn check_module_owner(cached: bool) {
    let sources = [run(compile(
        &Local,
        include_str!("storage_cases/check_module_owner.js"),
        CompileOptions {
            goal: Goal::Module,
            strict: false,
        },
        &Policy::default(),
    ))
    .unwrap()];
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let code = run(programs.retain(&Local, &mut budget, &sources[0])).unwrap();
    let mut original = Heap::new();
    if cached {
        run(programs.import_meta(&Local, &mut budget, &mut original, code)).unwrap();
    } else {
        // A first installation fixes the realm even before import.meta runs.
        programs
            .install_module(&Local, &mut budget, &mut original, code)
            .unwrap();
    }
    let mut peer = Heap::new();
    let mut env = Environments::<Local>::new();
    let capacity = Table::capacity(&Local, &mut budget, &sources).unwrap();
    let mut slots = vec![ModuleSlot::default(); capacity];
    let mut table = run(Table::cached(
        &Local,
        &mut budget,
        &sources,
        &mut slots,
        ROOT,
        code,
    ))
    .unwrap();
    let resources = [Resource::Fuel, Resource::Modules, Resource::MemoryBytes];
    let before = resources.map(|r| budget.used(r));
    let result = run(table.instantiate(&mut budget, &mut peer, &mut env, &mut programs, ROOT));
    assert_eq!(resources.map(|r| budget.used(r)), before);
    assert!(matches!(result, Err(Fault::InvalidState)));
    run(table.instantiate(&mut budget, &mut original, &mut env, &mut programs, ROOT)).unwrap();
    let added = table.node(ROOT).unwrap().instance().unwrap().code();
    let meta = run(programs.import_meta(&Local, &mut budget, &mut original, code)).unwrap();
    assert_ne!(
        run(programs.import_meta(&Local, &mut budget, &mut original, added)).unwrap(),
        meta
    );
}

/// A linked empty scope index cannot let a peer fund its first allocation.
#[test]
fn payer_survives_the_first_scope_link() {
    let mut budget = Budget::new(&Policy::default());
    let mut peer = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let mut other = Heap::new();
    let mut env = Environments::<Local>::new();
    assert!(matches!(
        heap.scope_owner(&budget),
        Err(Fault::InvalidState)
    ));
    // Without a registry, collecting reserved slack releases its payer.
    // No grant can survive that release and point at a peer's new allocation.
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    assert!(matches!(
        heap.scope_owner(&budget),
        Err(Fault::InvalidState)
    ));
    run(heap.collect(&Local, &mut budget)).unwrap();
    let mut temporary = Budget::new(&Policy::default());
    run(heap.reserve(&Local, &mut temporary, 1, 0)).unwrap();
    run(heap.collect(&Local, &mut temporary)).unwrap();
    for store in [&mut heap, &mut other] {
        run(store.reserve(&Local, &mut budget, 1, 0)).unwrap();
        store
            .create_object(
                &Local,
                &mut budget,
                jillclimb_heap::ObjectKind::Ordinary,
                None,
            )
            .unwrap();
    }
    let owner = heap.scope_owner(&budget).unwrap();
    let peer_owner = other.scope_owner(&budget).unwrap();
    let link = env.prepare_module_heap(&mut budget, owner.heap()).unwrap();
    assert!(matches!(link.commit(peer_owner), Err(Fault::InvalidState)));
    assert!(matches!(
        env.link_module_heap(&peer, owner),
        Err(Fault::InvalidState)
    ));
    env.link_module_heap(&budget, owner).unwrap();
    // Even an empty global batch may publish related heap declarations.
    let mut published = false;
    let mut batch = env
        .declarations(jillclimb_environment::EnvironmentId::GLOBAL)
        .unwrap();
    let name = jillclimb::StringId::new(0);
    assert!(matches!(
        batch.private(&Local, &mut peer, name),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        batch.create(
            &Local,
            &mut peer,
            name,
            jillclimb_environment::BindingKind::Mutable,
            None
        ),
        Err(Fault::InvalidState)
    ));
    let result = batch.commit_with(&Local, &mut peer, |_| {
        published = true;
        Ok(())
    });
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert!(!published);
    env.declarations(jillclimb_environment::EnvironmentId::GLOBAL)
        .unwrap()
        .commit(&Local, &mut budget)
        .unwrap();
    assert!(matches!(env.module_heap(&peer), Err(Fault::InvalidState)));
    assert!(matches!(
        run(env.reserve(&Local, &mut peer, 1)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::MemoryBytes), 0);
    assert_eq!(peer.used(Resource::Fuel), 0);
    run(env.reserve(&Local, &mut budget, 1)).unwrap();
    assert!(env.module_heap(&budget).unwrap() == owner.heap());
}

/// A stop on the lent payer must also invalidate the pending scope link.
#[test]
fn stopped_installation_leaves_scopes_unbound() {
    struct Cancelled;
    impl jillclimb_policy::Cancellation for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
    }

    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    heap.create_object(
        &Local,
        &mut budget,
        jillclimb_heap::ObjectKind::Ordinary,
        None,
    )
    .unwrap();
    let owner = heap.scope_owner(&budget).unwrap();
    let mut env = Environments::<Local>::new();
    let mut link = env.prepare_module_heap(&mut budget, owner.heap()).unwrap();
    assert!(link.budget().poll(&Cancelled).is_err());
    assert!(matches!(link.commit(owner), Err(Fault::Cancelled)));
    let mut peer = Budget::new(&Policy::default());
    run(env.reserve(&Local, &mut peer, 1)).unwrap();
}

/// Only the original live payer may reopen a linked module for evaluation.
#[test]
fn evaluation_reset_preserves_the_admitted_order_and_payer() {
    let [_, _, standalone] = registry();
    let sources = [standalone];
    for cancel in [false, true] {
        let loader = Loader::default();
        let mut budget = Budget::new(&Policy::default());
        let mut peer = Budget::new(&Policy::default());
        let mut programs = Programs::new();
        let mut heap = run(jillclimb_bootstrap::initialize(&loader, &mut budget)).unwrap();
        let mut env = Environments::<Loader>::new();
        let code = run(programs.retain(&loader, &mut budget, &sources[0])).unwrap();
        let capacity = Table::capacity(&loader, &mut budget, &sources).unwrap();
        let mut slots = vec![ModuleSlot::default(); capacity];
        let mut table = run(Table::cached(
            &loader,
            &mut budget,
            &sources,
            &mut slots,
            ROOT,
            code,
        ))
        .unwrap();
        let mut memory = budget
            .reserve(&loader, jillclimb_policy::live::MemoryBytes, 0)
            .unwrap();
        let mut walk = jillclimb_table::Walk::new(ROOT, &mut table, &mut memory).unwrap();
        assert!(run(walk.pending()).unwrap().is_none());
        assert_eq!(walk.first().unwrap(), ROOT);
        run(table.instantiate(&mut memory, &mut heap, &mut env, &mut programs, ROOT)).unwrap();
        let resources = [Resource::Fuel, Resource::MemoryBytes];
        let before = resources.map(|r| memory.used(r));
        assert!(matches!(
            table.reset_evaluation(&mut peer, ROOT),
            Err(Fault::InvalidState)
        ));
        assert!(table.node(ROOT).unwrap().active);
        if cancel {
            loader.cancelled.store(true, Relaxed);
            assert!(matches!(
                table.reset_evaluation(&mut memory, ROOT),
                Err(Fault::Cancelled)
            ));
            loader.cancelled.store(false, Relaxed);
            assert!(matches!(
                table.reset_evaluation(&mut memory, ROOT),
                Err(Fault::Cancelled)
            ));
            assert!(table.node(ROOT).unwrap().active);
            assert_eq!(resources.map(|r| memory.used(r)), before);
            continue;
        }
        table.reset_evaluation(&mut memory, ROOT).unwrap();
        assert!(!table.node(ROOT).unwrap().active);
        // A rejected reload leaves the ordered revisit available.
        assert!(matches!(
            jillclimb_table::Walk::new(ROOT, &mut table, &mut memory),
            Err(Fault::InvalidState)
        ));
        assert_eq!(resources.map(|r| memory.used(r)), before);
        assert_eq!(
            run(jillclimb_table::revisit(&mut table, &mut memory, ROOT)).unwrap(),
            ROOT
        );
    }
}

/// Collecting the last script releases the buffer. The next script may
/// reuse its index, while the payer and prior source grants remain distinct.
#[test]
fn collecting_last_script_retains_payer_and_invalidates_referrer() {
    let policy = Policy::default();
    let script = run(compile(
        &Local,
        include_str!("storage_cases/fresh_walk.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut programs = Programs::new();
    let mut budget = Budget::new(&policy);
    let mut peer = Budget::new(&policy);
    let first = run(programs.retain(&Local, &mut budget, &script)).unwrap();
    let grant = programs.referrer(&budget, first).unwrap().into_parts().0;
    let registry = programs.registry(&budget).unwrap();
    let charged = budget.used(Resource::MemoryBytes);
    let mut slots = [jillclimb_gc::GcSlot::default()];
    let lengths = [0, 0, 1, 0, 0, 0, 0, 0];
    let mut gc = jillclimb_gc::Gc::new(&mut slots, lengths, &|| false).unwrap();
    let trace = programs.gc_roots(&mut gc).unwrap();
    assert!(matches!(
        trace.compact(&mut gc, &mut budget),
        Err(Fault::InvalidState)
    ));
    let mut gc = jillclimb_gc::Gc::new(&mut slots, lengths, &|| false).unwrap();
    let trace = programs.gc_roots(&mut gc).unwrap();
    gc.plan().unwrap();
    assert!(matches!(
        trace.compact(&mut gc, &mut peer),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), charged);
    let mut gc = jillclimb_gc::Gc::new(&mut slots, lengths, &|| false).unwrap();
    let trace = programs.gc_roots(&mut gc).unwrap();
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert!(matches!(
        run(programs.retain(&Local, &mut peer, &script)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(peer.used(Resource::MemoryBytes), 0);
    let next = run(programs.retain(&Local, &mut budget, &script)).unwrap();
    assert_eq!(next, first);
    assert!(programs.registry(&budget).unwrap() == registry);
    assert_ne!(
        programs.referrer(&budget, next).unwrap().into_parts().0,
        grant
    );
    assert_eq!(budget.used(Resource::MemoryBytes), charged);
}

/// Both tables have the same payer, index and code. Only one is live.
#[test]
fn preserve_live_script_on_peer_plan() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let policy = Policy::default();
    let script = run(compile(
        &Local,
        include_str!("storage_cases/fresh_walk.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut budget = Budget::new(&policy);
    let mut live = Programs::new();
    let mut dead = Programs::new();
    let id = run(live.retain(&Local, &mut budget, &script)).unwrap();
    assert_eq!(run(dead.retain(&Local, &mut budget, &script)).unwrap(), id);
    let charged = budget.used(Resource::MemoryBytes);
    let grant = live.referrer(&budget, id).unwrap().into_parts().0;
    let mut slots = [GcSlot::default()];
    let mut other = [GcSlot::default()];
    let lengths = [0, 0, 1, 0, 0, 0, 0, 0];
    let mut gc = Gc::new(&mut slots, lengths, &|| false).unwrap();
    let mut peer = Gc::new(&mut other, lengths, &|| false).unwrap();
    let keep = live.gc_roots(&mut gc).unwrap();
    let remove = dead.gc_roots(&mut peer).unwrap();
    gc.index(Space::Program, id.0).unwrap();
    assert!(matches!(gc.pop().unwrap(), Some((Space::Program, 0))));
    assert!(matches!(
        keep.visit(id.0, &mut peer),
        Err(Fault::InvalidState)
    ));
    keep.visit(id.0, &mut gc).unwrap();
    gc.plan().unwrap();
    peer.plan().unwrap();
    let result = keep.compact(&mut peer, &mut budget);
    assert_eq!(live.gc_len().unwrap(), 1);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::MemoryBytes), charged);
    assert_eq!(live.referrer(&budget, id).unwrap().into_parts().0, grant);
    remove.compact(&mut peer, &mut budget).unwrap();
    assert_eq!(dead.gc_len().unwrap(), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), charged / 2);
}
