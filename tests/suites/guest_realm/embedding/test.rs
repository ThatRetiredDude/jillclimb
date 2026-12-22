//! Interactions between distinct ECMAScript globals within one running instance.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Atom, Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostDispatch, HostResult, Immediate, Limit, ObjectHandle, Policy, Program, Realm,
    RealmSetup, Resource, SnapshotReader, Timeout, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (HeapSlots, heap_slots, $element:ty) => {
        type HeapSlots = Vec<$element>;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
            if let Some(largest) = &self.grow_only
                && count < largest.fetch_max(count, Relaxed)
            {
                self.refused.store(true, Relaxed);
                return Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err());
            }
            poll_fn(|_| {
                if self.pause.load(Relaxed) {
                    Poll::Pending
                } else {
                    Poll::Ready(jillclimb_host::storage(count))
                }
            })
            .await
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const CREATE: ExtensionId = ExtensionId::new(1);
const DRAIN: ExtensionId = ExtensionId::new(2);
const STOP_CALLS: ExtensionId = ExtensionId::new(3);
static SETUP: RealmSetup = RealmSetup::new(None, &[]);

#[derive(Default)]
struct Services {
    pause: AtomicBool,
    grow_only: Option<AtomicUsize>,
    refused: AtomicBool,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    call_limit: Option<usize>,
    stop_calls: AtomicBool,
    clock: jillclimb_host::ManualClock,
}

impl Services {
    fn with_call_limit(n: usize) -> Self {
        Self {
            call_limit: Some(n),
            ..Self::default()
        }
    }

    fn start(&self, policy: &Policy) -> Realm<'_, Self> {
        let realm = Realm::new(self, policy);
        let binding = HostBinding::Function {
            arity: 0,
            service: CREATE,
        };
        run(realm.install(None, "create", binding)).unwrap();
        realm
    }
}

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(!self.revoked.load(Relaxed))
    }
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl ExtensionHost for Services {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        if service == DRAIN {
            return Ok(Some(HostResult::RunPromiseJobs));
        }
        if service == STOP_CALLS {
            host.stop_calls.store(true, Relaxed);
            return Ok(Some(HostResult::Return(Immediate::Undefined)));
        }
        assert_eq!(service, CREATE);
        host.pause
            .store(call.arguments() == [Value::Boolean(true)], Relaxed);
        Ok(Some(HostResult::CreateRealm(&SETUP)))
    }
}

impl jillclimb::ClockHost<TryReserveError> for Services {
    type Clock = jillclimb_host::ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

impl<C: Copy + Send> jillclimb::StackHost<C> for Services {
    type Callers = Self;

    fn frame_provider(&self) -> &Self::Callers {
        self
    }

    fn call_limit(&self) -> Option<usize> {
        if self.stop_calls.load(Relaxed) {
            Some(0)
        } else {
            self.call_limit
        }
    }
}

jillclimb_host::implement_storage!(Services => storage; clock, realms, scripts, callers);

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn check(realm: &Realm<'_, Services>, source: &str) {
    let value = run(realm.execute(&program(source))).unwrap_or_else(|e| panic!("{source}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{source}");
}

fn install_drain(realm: &Realm<'_, Services>) {
    let binding = HostBinding::Function {
        arity: 0,
        service: DRAIN,
    };
    run(realm.install(None, "drain", binding)).unwrap();
}

fn round_trip<'a>(
    realm: &Realm<'_, Services>,
    host: &'a Services,
    policy: &Policy,
    encoding: Encoding,
    object: ObjectHandle,
) -> (Realm<'a, Services>, ObjectHandle) {
    let root = realm.retain_object(object).unwrap();
    let mut image = Output::new(encoding);
    let saved = realm.snapshot(&mut image).unwrap();
    let copy = run(Realm::restore(host, policy, &saved, &mut image.input())).unwrap();
    let object = {
        let restored = copy
            .restored_object(saved.object(root.key()).unwrap())
            .unwrap();
        copy.object_handle(&restored).unwrap()
    };
    (copy, object)
}

fn eval_object(realm: &Realm<'_, Services>, source: &str) -> ObjectHandle {
    let value =
        run(realm.execute_value(&program(source))).unwrap_or_else(|e| panic!("{source}: {e}"));
    let ValueHandle::Object(id) = value else {
        panic!("expected an object, got {value:?} from {source}")
    };
    id
}

/// Argument forwarding must preserve objects by identity. Sloppy receiver
/// boxing, arguments objects and array literals belong to the function's realm.
#[test]
fn forwarded_arguments_and_receivers() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/forwarded_arguments_and_receivers.js"),
    );
}

/// A boxed integer keeps its prototype across globals. For a primitive,
/// JSON looks up `toJSON` in the serializing function's realm.
#[test]
fn crossed_integer_serialization() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/crossed_integer_serialization.js"),
    );
}

/// Construction falls back to the new target's realm. The first compare
/// getter owns the cached callable and its errors across all three globals.
#[test]
fn crossed_collator() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/crossed_collator.js"));
    }
}

/// A borrowed formatter and nested JSON calls resume in their own realms
/// after invoking callbacks whose globals belong to a third realm.
#[test]
fn nested_json_and_date_formatting() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/nested_json_and_date_formatting.js"),
    );
}

/// A primitive prototype selects the ultimate new target's realm through a
/// bound function. A foreign intrinsic Array is ignored only as the constructor.
#[test]
fn constructor_and_species_fallback() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/constructor_and_species_fallback.js"),
    );
    check(
        &realm,
        include_str!("cases/constructor_and_species_fallback_2.js"),
    );
}

/// A primitive prototype uses the new target's realm. Only that path
/// visits bound and proxy targets after the getter may have revoked one.
#[test]
fn disposable_prototypes() {
    let host = Services::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/disposable_prototypes.js"));
    }
}

/// A prototype trap revokes its own proxy before suspending. After a thread
/// switch only a primitive result requires walking the revoked new target.
#[test]
fn suspended_disposable_prototype() {
    let source = include_str!("cases/suspended_disposable_prototype.js");
    for name in ["DisposableStack", "AsyncDisposableStack"] {
        for primitive in [false, true] {
            let code = program(&format!(
                include_str!("cases/suspended_disposable_prototype.js.in"),
                source = source,
                name = name,
                primitive = primitive
            ));
            for policy in [Policy::default(), Policy::permissive()] {
                let host = Services::default();
                let realm = host.start(&policy);
                let mut pending = pin!(realm.execute(&code));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(realm.has_ready_job(), Err(ExecutionError::Busy)));
                host.pause.store(false, Relaxed);
                let result =
                    std::thread::scope(|scope| scope.spawn(move || run(pending)).join().unwrap());
                assert_eq!(result.unwrap(), Value::Boolean(true), "{name} {primitive}");
            }
        }
    }
}

/// Species construction allocates both the view and its buffer in the
/// selected constructor's realm, not necessarily the borrowed method's.
#[test]
fn typed_species_buffer_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/typed_species_buffer_realm.js"));
}

/// A constructor error after species selection belongs to the constructor's
/// realm, even when the borrowed method resumes after a guest getter.
#[test]
fn typed_species_error_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/typed_species_error_realm.js"));
}

/// A borrowed copying method chooses its own realm and the receiver's
/// element type, even after a comparator calls back into a different realm.
#[test]
fn borrowed_typed_array_copies() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/borrowed_typed_array_copies.js"));
    }
}

/// Borrowed sort methods create their result or error in the method's realm
/// after returning from proxy traps and a comparison in the caller's realm.
#[test]
fn borrowed_sort_resumptions() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/borrowed_sort_resumptions.js"));
    }
}

/// A derived constructor's return is checked in its caller's realm.
/// Errors thrown while evaluating its body keep their original identity.
#[test]
fn derived_return_errors_follow_the_caller() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            include_str!("cases/derived_return_errors_follow_the_caller.js"),
        );
        for probe in [
            include_str!("cases/derived_return_errors_follow_the_caller_2.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_3.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_4.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_5.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_6.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_7.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_8.js"),
            include_str!("cases/derived_return_errors_follow_the_caller_9.js"),
        ] {
            check(&realm, probe);
        }
    }
}

/// A borrowed @@hasInstance runs in its own realm, even through a bound
/// target. An absent handler uses the caller's. Guest throws keep their identity.
#[test]
fn instance_error_realm() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/instance_error_realm.js"));
    }
}

/// Collection diagnostics use the borrowed method's realm independently
/// of the receiver's realm and either global `TypeError` binding.
#[test]
fn borrowed_collection_errors() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/borrowed_collection_errors.js"));
    }
}

/// Promise scheduling stays FIFO across globals. Result promises use the
/// constructor's realm, while handler results and errors use each handler's.
#[test]
fn reaction_realms() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/reaction_realms.js"));
    for observation in [
        include_str!("cases/reaction_realms_2.js"),
        include_str!("cases/reaction_realms_3.js"),
        include_str!("cases/reaction_realms_4.js"),
    ] {
        assert!(run(realm.run_next_job()).unwrap());
        check(&realm, observation);
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Alternating calls share one guest frame limit. A quota failure passes
/// through a pending catch in the original global.
#[test]
fn frame_boundary() {
    let host = Services::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(8));
    let realm = host.start(&policy);
    check(&realm, include_str!("cases/frame_boundary.js"));
    assert!(matches!(
        run(realm.execute(&program(include_str!("cases/frame_boundary_2.js")))),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

/// The two globals share one allowance for compilation from guest strings,
/// even when the calls are made from separate top-level evaluations.
#[test]
fn parse_work_boundary() {
    let host = Services::default();
    let mut policy = Policy::permissive();
    let first = include_str!("cases/parse_work_boundary.js");
    let second = include_str!("cases/parse_work_boundary_2.js");
    let baseline = host.start(&policy);
    check(&baseline, first);
    check(&baseline, second);
    policy.set(
        Resource::ParseWork,
        Limit::Finite(baseline.used(Resource::ParseWork).unwrap()),
    );
    let realm = host.start(&policy);
    check(&realm, first);
    check(&realm, second);
    assert!(matches!(
        run(realm.execute(&program(include_str!("cases/parse_work_boundary_3.js")))),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
    ));
}

/// An in-flight realm cannot be entered again. Revocation and cancellation
/// during provisional storage must prevent publication in either preset.
#[test]
fn interrupted_creation() {
    use jillclimb::{SecondaryRealmHost, SecondaryRealmPermission};

    let program = program(include_str!("cases/interrupted_creation.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [true, false] {
            let host = Services::default();
            let realm = host.start(&policy);
            let mut pending = pin!(realm.execute(&program));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(matches!(pending.as_mut().poll(&mut cx), Poll::Pending));
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Busy)
            ));
            let prior = host.secondary_realms();
            host.cancelled.store(cancel, Relaxed);
            host.revoked.store(!cancel, Relaxed);
            assert!(prior.granted());
            assert_eq!(host.secondary_realms().granted(), cancel);
            host.pause.store(false, Relaxed);
            let result = pending.poll(&mut cx);
            assert!(
                matches!(
                    (cancel, &result),
                    (
                        true,
                        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                    ) | (
                        false,
                        Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::SecondaryRealms
                        ))))
                    )
                ),
                "{result:?}"
            );
            host.cancelled.store(false, Relaxed);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
    }
}

/// A suspended creation can publish distinct globals on another thread.
/// Dropping it retires the instance and permits retry with a fresh one.
#[test]
fn resume_or_drop_child_creation() {
    let script = program(include_str!("cases/resume_or_drop_child_creation.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        for resume in [false, true] {
            let realm = host.start(&policy);
            {
                let mut pending = pin!(realm.execute(&script));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(
                    run(realm.execute(&script)),
                    Err(ExecutionError::Busy)
                ));
                if resume {
                    host.pause.store(false, Relaxed);
                    let result = std::thread::scope(|scope| {
                        scope.spawn(move || run(pending)).join().unwrap()
                    });
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            }
            if resume {
                check(
                    &realm,
                    include_str!("cases/resume_or_drop_child_creation_2.js"),
                );
            } else {
                host.pause.store(false, Relaxed);
                assert!(matches!(
                    run(realm.execute(&script)),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
        }
    }
}

/// Deep mutual calls switch globals on the guest stack. Both globals
/// restore their lexical bindings when the calls unwind.
#[test]
fn crossed_stack_depth() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let host = Services::default();
            let realm = host.start(&Policy::default());
            check(&realm, include_str!("cases/crossed_stack_depth.js"));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The queued function chooses the realm for allocations made before
/// calling it, including resolving functions and proxy argument arrays.
#[test]
fn deferred_callback_realms() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/deferred_callback_realms.js"));
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, include_str!("cases/deferred_callback_realms_2.js"));
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, include_str!("cases/deferred_callback_realms_3.js"));
    // Reverse the globals and use the rejection handler.
    check(&realm, include_str!("cases/deferred_callback_realms_4.js"));
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, include_str!("cases/deferred_callback_realms_5.js"));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A callback revoked after scheduling still rejects in the unique
/// realm. The job must run the rejection handler on a separate turn.
#[test]
fn revoked_single_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::permissive());
    check(&realm, include_str!("cases/revoked_single_realm.js"));
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, include_str!("cases/revoked_single_realm_2.js"));
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, include_str!("cases/revoked_single_realm_3.js"));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Parked Array factories and asynchronous generators retain their
/// defining intrinsics when the host delivers each job separately.
#[test]
fn suspended_native_and_generator() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/suspended_native_and_generator.js"),
    );
    for _ in 0..16 {
        if !run(realm.run_next_job()).unwrap() {
            break;
        }
    }
    assert!(!run(realm.run_next_job()).unwrap());
    check(
        &realm,
        include_str!("cases/suspended_native_and_generator_2.js"),
    );
}

/// A yield produces its result inside the generator. Completion uses
/// the exact resuming method's realm, including a borrowed return.
#[test]
fn generator_result_contexts() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/generator_result_contexts.js"));
}

/// A proxy revoked before enqueueing uses the enqueueing realm. Revocation
/// after enqueueing preserves the target's realm, including dormant then
/// and catch handlers, thenables, bound proxies and borrowed methods.
#[test]
fn revoked_job_realm() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/revoked_job_realm.js"));
        for _ in 0..7 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(&realm, include_str!("cases/revoked_job_realm_2.js"));
        for _ in 0..7 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(&realm, include_str!("cases/revoked_job_realm_3.js"));
    }
}

/// Strict tail calls can retire a frame in another realm. Forwarding
/// through a borrowed apply, a proxy and a bound function keeps the final
/// callee's globals and error prototypes without reviving a retired caller.
#[test]
fn tail_calls_restore_the_remaining_caller() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(5));
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            include_str!("cases/tail_calls_restore_the_remaining_caller.js"),
        );
        check(
            &realm,
            include_str!("cases/tail_calls_restore_the_remaining_caller_2.js"),
        );
    }
}

/// Notify and timeout settle a foreign wait in its resolver's realm. A
/// handler revoked only after settlement keeps the target's realm.
#[test]
fn atomic_wait_reaction_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.clock.set(0);
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/atomic_wait_reaction_realms.js"));
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::PendingAt(1));
        host.clock.set(1);
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
        check(
            &realm,
            include_str!("cases/atomic_wait_reaction_realms_2.js"),
        );
        for _ in 0..6 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(
            &realm,
            include_str!("cases/atomic_wait_reaction_realms_3.js"),
        );
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(
            &realm,
            include_str!("cases/atomic_wait_reaction_realms_4.js"),
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A borrowed disposeAsync creates its own realm's intrinsic Promise and
/// suppresses in its own realm after a guest callback and an await.
#[test]
fn async_stack_realm() {
    let host = Services::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/async_stack_realm.js"));
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(&realm, include_str!("cases/async_stack_realm_2.js"));
    }
}

/// The old resource record lacks the registering realm of a sync wrapper.
/// Decline that ambiguous operation before invoking a borrowed fallback.
#[test]
fn ambiguous_disposal_realm() {
    let host = Services::default();
    let code = program(include_str!("cases/ambiguous_disposal_realm.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        assert!(matches!(
            run(realm.execute(&code)),
            Err(ExecutionError::Fault(Fault::Unsupported))
        ));
    }
}

fn limited_calls(source: &str) {
    let host = Services::with_call_limit(3);
    let realm = host.start(&Policy::default());
    check(&realm, include_str!("cases/limited_calls.js"));
    check(&realm, source);
}

/// A rejected native call has no callee realm. A throw inside an admitted
/// built-in still belongs to that built-in's realm.
#[test]
fn rejected_native_call_realm() {
    limited_calls(include_str!("cases/rejected_native_call_realm.js"));
}

/// The synthesized base constructor also enters its realm only after admission.
#[test]
fn rejected_base_constructor_realm() {
    limited_calls(include_str!("cases/rejected_base_constructor_realm.js"));
}

/// Refusing a job preserves its quota charge and FIFO position. After
/// restore, the refused handler throws once and its chain observes that throw.
#[test]
fn deferred_job_retry_after_restore() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = host.start(&policy);
    let chain = eval_object(
        &realm,
        include_str!("cases/deferred_job_retry_after_restore.js"),
    );

    let zero = Services::with_call_limit(0);
    let (blocked, chain) = round_trip(&realm, &zero, &policy, Encoding::Fixed, chain);
    let chain = blocked.retain_object(chain).unwrap();
    let save = || {
        let mut image = Output::new(Encoding::Fixed);
        blocked.snapshot(&mut image).unwrap();
        image
    };
    let before = save();
    for _ in 0..3 {
        assert!(matches!(
            run(blocked.run_next_job()),
            Err(ExecutionError::JobCallLimit)
        ));
        assert_eq!(blocked.used(Resource::Jobs).unwrap(), 2);
        assert_eq!(
            blocked
                .promise_result(blocked.object_handle(&chain).unwrap())
                .unwrap(),
            None
        );
    }
    assert!(
        before.bytes() == save().bytes(),
        "refusal changed the image"
    );
    check(
        &blocked,
        include_str!("cases/deferred_job_retry_after_restore_2.js"),
    );

    let one = Services::with_call_limit(1);
    let (retry, chain) = round_trip(
        &blocked,
        &one,
        &policy,
        Encoding::Varint,
        blocked.object_handle(&chain).unwrap(),
    );
    let chain = retry.retain_object(chain).unwrap();
    assert!(run(retry.run_next_job()).unwrap());
    check(
        &retry,
        include_str!("cases/deferred_job_retry_after_restore_3.js"),
    );
    assert!(run(retry.run_next_job()).unwrap());
    check(
        &retry,
        include_str!("cases/deferred_job_retry_after_restore_4.js"),
    );
    assert_eq!(
        retry
            .promise_result(retry.object_handle(&chain).unwrap())
            .unwrap(),
        None
    );
    assert!(run(retry.run_next_job()).unwrap());
    assert!(matches!(
        retry.promise_result(retry.object_handle(&chain).unwrap()),
        Err(ExecutionError::Exception(ValueHandle::Number(7.0)))
    ));
    assert!(!run(retry.run_next_job()).unwrap());
    assert_eq!(retry.used(Resource::Jobs).unwrap(), 0);
}

/// A saturated drain can resume a parked body. It must stop at the
/// first new guest call, even when another parked body follows it.
#[test]
fn deferred_job_between_awaits() {
    let host = Services::with_call_limit(3);
    let realm = host.start(&Policy::default());
    install_drain(&realm);
    check(&realm, include_str!("cases/deferred_job_between_awaits.js"));
    let saturated = run(realm.execute(&program(include_str!(
        "cases/deferred_job_between_awaits_2.js"
    ))));
    check(
        &realm,
        include_str!("cases/deferred_job_retry_after_restore_3.js"),
    );
    assert_eq!(realm.used(Resource::Jobs).unwrap(), 2);
    assert_eq!(saturated.unwrap(), Value::Boolean(true));

    check(
        &realm,
        include_str!("cases/deferred_job_between_awaits_3.js"),
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Once deferred, thenable assimilation must use the method already
/// read from the original receiver, ahead of later queued reactions.
#[test]
fn deferred_job_keeps_then_method() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = host.start(&policy);
    let result = eval_object(
        &realm,
        include_str!("cases/deferred_job_keeps_then_method.js"),
    );
    let limited = Services::with_call_limit(2);
    let (realm, result) = round_trip(&realm, &limited, &policy, Encoding::Fixed, result);
    let result = realm.retain_object(result).unwrap();
    install_drain(&realm);
    let saturated = run(realm.execute(&program(include_str!(
        "cases/deferred_job_keeps_then_method_2.js"
    ))));
    check(
        &realm,
        include_str!("cases/deferred_job_keeps_then_method_3.js"),
    );
    assert_eq!(realm.used(Resource::Jobs).unwrap(), 2);
    assert_eq!(
        realm
            .promise_result(realm.object_handle(&result).unwrap())
            .unwrap(),
        None
    );
    assert_eq!(saturated.unwrap(), Value::Undefined);

    assert!(run(realm.run_next_job()).unwrap());
    check(
        &realm,
        include_str!("cases/deferred_job_keeps_then_method_4.js"),
    );
    assert_eq!(
        realm
            .promise_result(realm.object_handle(&result).unwrap())
            .unwrap(),
        Some(ValueHandle::Number(7.0))
    );
    assert!(run(realm.run_next_job()).unwrap());
    check(
        &realm,
        include_str!("cases/deferred_job_keeps_then_method_5.js"),
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A revoker that fits when a scope opens still fits after a top-level
/// checkpoint. Resumption should not add a language-level caller.
#[test]
fn direct_disposal_after_checkpoint() {
    let host = Services::with_call_limit(2);
    for body in [
        include_str!("cases/direct_disposal_after_checkpoint.js.in"),
        include_str!("cases/direct_disposal_after_checkpoint_2.js.in"),
        include_str!("cases/direct_disposal_after_checkpoint_3.js.in"),
    ] {
        let realm = host.start(&Policy::default());
        let source = format!(
            include_str!("cases/direct_disposal_after_checkpoint_4.js.in"),
            body = body
        );
        let ValueHandle::Object(close) = run(realm.execute_value(&program(&source))).unwrap()
        else {
            panic!("missing function")
        };
        let ValueHandle::Object(promise) =
            run(realm.call(close, ValueHandle::Undefined, &[])).unwrap()
        else {
            panic!("missing promise")
        };
        while run(realm.run_next_job()).unwrap() {}
        check(
            &realm,
            include_str!("cases/direct_disposal_after_checkpoint_5.js"),
        );
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(ValueHandle::Undefined)
        );
    }
}

/// Nested dispatch needs five live frames (script, drain, job, handler,
/// leaf). Four of these occupy slots in the language call limit.
#[test]
fn nested_job_frame_quota() {
    let drain = |calls, frames| {
        let host = Services::with_call_limit(calls);
        let mut policy = Policy::default();
        policy.set(Resource::Frames, Limit::Finite(frames));
        let realm = host.start(&policy);
        install_drain(&realm);
        run(realm.execute(&program(include_str!("cases/nested_job_frame_quota.js"))))
    };
    assert_eq!(drain(4, 5).unwrap(), Value::Boolean(true));
    assert_eq!(drain(3, 5).unwrap(), Value::Boolean(false));
    assert!(matches!(
        drain(4, 4),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

fn lower_limit_during_handler(setup: &str, observers: usize, expected: &str) {
    for reject in [true, false] {
        let host = Services::default();
        let realm = host.start(&Policy::default());
        let binding = HostBinding::Function {
            arity: 0,
            service: STOP_CALLS,
        };
        run(realm.install(None, "stopCalls", binding)).unwrap();
        check(
            &realm,
            &format!(
                include_str!("cases/lower_limit_during_handler.js.in"),
                reject = reject
            ),
        );
        check(
            &realm,
            include_str!("cases/lower_limit_during_handler_2.js"),
        );
        check(&realm, setup);
        let ran = run(realm.run_next_job());
        assert!(host.stop_calls.swap(false, Relaxed));
        assert!(matches!(ran, Ok(true)), "reject={reject}: {ran:?}");
        for _ in 0..observers {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(
            &realm,
            include_str!("cases/lower_limit_during_handler_3.js"),
        );
        check(&realm, expected);
    }
}

/// Lowering the host limit cannot strand an admitted handler's completion.
#[test]
fn promise_forward_after_limit_change() {
    lower_limit_during_handler(
        include_str!("cases/promise_forward_after_limit_change.js"),
        1,
        include_str!("cases/promise_forward_after_limit_change_2.js"),
    );
}

/// The resolver itself fits the admitted slot. A then getter does not;
/// returning the object rejects, while throwing it preserves its identity.
#[test]
fn getter_forward_after_limit_change() {
    lower_limit_during_handler(
        include_str!("cases/getter_forward_after_limit_change.js"),
        1,
        include_str!("cases/promise_forward_after_limit_change_2.js"),
    );
}

/// A species can return one object but supply callbacks from another.
#[test]
fn unrelated_forward_after_limit_change() {
    lower_limit_during_handler(
        include_str!("cases/unrelated_forward_after_limit_change.js"),
        1,
        include_str!("cases/promise_forward_after_limit_change_2.js"),
    );
}

/// Direct and bound species callbacks receive the selected completion
/// in the handler's slot. A deeper guest call uses the new host limit.
#[test]
fn species_forward_after_limit_change() {
    lower_limit_during_handler(
        include_str!("cases/species_forward_after_limit_change.js"),
        0,
        include_str!("cases/species_forward_after_limit_change_2.js"),
    );
}

/// A queued handler is the first guest call on a fresh job stack.
/// A second guest call must still obey the restored host's limit.
#[test]
fn direct_reaction_after_restore() {
    let policy = Policy::default();
    let host = Services::default();
    let realm = host.start(&policy);
    let ValueHandle::Object(promise) = run(realm.execute_value(&program(include_str!(
        "cases/direct_reaction_after_restore.js"
    ))))
    .unwrap() else {
        panic!("missing promise")
    };
    let mut data = Output::new(Encoding::Fixed);
    let promise = realm.retain_object(promise).unwrap();
    let checkpoint = realm.snapshot(&mut data).unwrap();
    for (limit, expected) in [(1, 0.0), (2, 1.0)] {
        let limited = Services::with_call_limit(limit);
        let realm = run(Realm::restore(
            &limited,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        let promise = realm
            .restored_object(checkpoint.object(promise.key()).unwrap())
            .unwrap();
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            realm
                .promise_result(realm.object_handle(&promise).unwrap())
                .unwrap(),
            Some(ValueHandle::Number(expected))
        );
        check(
            &realm,
            if limit == 1 {
                include_str!("cases/direct_reaction_after_restore_2.js")
            } else {
                include_str!("cases/direct_reaction_after_restore_3.js")
            },
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Nullish resources still defer cleanup at the call limit. Earlier
/// disposers then run once, with the original error as the suppressed value.
#[test]
fn deferred_await_at_call_limit() {
    // The script, async function and disposer fit, but a separate call to
    // Promise.resolve on top of the await continuation would not.
    let host = Services::with_call_limit(3);
    for placeholder in ["null", "undefined"] {
        let realm = host.start(&Policy::default());
        let script = format!(
            include_str!("cases/deferred_await_at_call_limit.js.in"),
            placeholder = placeholder
        );
        let promise = eval_object(&realm, &script);
        assert_eq!(realm.promise_result(promise).unwrap(), None);
        check(
            &realm,
            include_str!("cases/deferred_await_at_call_limit_2.js"),
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        check(
            &realm,
            include_str!("cases/deferred_await_at_call_limit_3.js"),
        );
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(ValueHandle::Boolean(true))
        );
    }
}

/// Completing an admitted async function must settle its own promise,
/// even when a new guest call would fail the language stack check.
#[test]
fn async_completion_at_call_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    let start = |body: &str| {
        let script = format!(
            include_str!("cases/async_completion_at_call_limit.js.in"),
            body = body
        );
        eval_object(&realm, &script)
    };
    assert_eq!(
        realm
            .promise_result(start(include_str!(
                "cases/async_completion_at_call_limit_2.js.in"
            )))
            .unwrap(),
        Some(ValueHandle::Number(1.0))
    );
    assert!(matches!(
        realm.promise_result(start(include_str!(
            "cases/async_completion_at_call_limit_3.js.in"
        ))),
        Err(ExecutionError::Exception(ValueHandle::Number(2.0)))
    ));
    // Neither await nor return can lend its internal frame to a then getter.
    check(
        &realm,
        include_str!("cases/async_completion_at_call_limit_4.js"),
    );
    let awaited = start(include_str!("cases/async_completion_at_call_limit_5.js.in"));
    assert_eq!(realm.promise_result(awaited).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    for promise in [
        awaited,
        start(include_str!("cases/async_completion_at_call_limit_6.js.in")),
    ] {
        assert!(matches!(
            realm.promise_result(promise),
            Err(ExecutionError::Exception(ValueHandle::Object(_)))
        ));
        check(
            &realm,
            include_str!("cases/async_completion_at_call_limit_7.js"),
        );
    }
}

/// A native async stack settles its own promise both immediately and after
/// an implicit await. A user-supplied disposer is an ordinary guest call.
#[test]
fn native_disposal_at_call_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    let empty = eval_object(
        &realm,
        include_str!("cases/native_disposal_at_call_limit.js"),
    );
    assert_eq!(
        realm.promise_result(empty).unwrap(),
        Some(ValueHandle::Undefined)
    );
    let deferred = eval_object(
        &realm,
        include_str!("cases/native_disposal_at_call_limit_2.js"),
    );
    assert_eq!(realm.promise_result(deferred).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        realm.promise_result(deferred).unwrap(),
        Some(ValueHandle::Undefined)
    );
    assert!(!run(realm.run_next_job()).unwrap());

    // Even an intrinsic resolver can be a guest-selected disposer.
    let other = eval_object(
        &realm,
        include_str!("cases/native_disposal_at_call_limit_3.js"),
    );
    let result = eval_object(
        &realm,
        include_str!("cases/native_disposal_at_call_limit_4.js"),
    );
    assert!(matches!(
        realm.promise_result(result),
        Err(ExecutionError::Exception(ValueHandle::Object(_)))
    ));
    assert_eq!(realm.promise_result(other).unwrap(), None);
}

/// Array.fromAsync can return a thenable. Its own resolution is internal
/// but property lookups during assimilation still enforce guest call limits.
#[test]
fn native_array_at_call_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    let promise = eval_object(&realm, include_str!("cases/native_array_at_call_limit.js"));
    assert!(matches!(
        realm.promise_result(promise),
        Ok(Some(ValueHandle::Object(_)))
    ));
    let rejected = eval_object(
        &realm,
        include_str!("cases/native_array_at_call_limit_2.js"),
    );
    assert!(matches!(
        realm.promise_result(rejected),
        Err(ExecutionError::Exception(ValueHandle::Object(_)))
    ));
    check(
        &realm,
        include_str!("cases/async_completion_at_call_limit_7.js"),
    );
}

/// An explicit resolver call and a guest species getter still require
/// their own guest frames, even if the resolver is an intrinsic function.
#[test]
fn guest_promise_calls_at_call_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    check(
        &realm,
        include_str!("cases/guest_promise_calls_at_call_limit.js"),
    );
}

/// Dispatching a parked frame does not require another guest call. The
/// reaction must survive a checkpoint and settle the original promise once.
#[test]
fn resume_at_call_limit() {
    let host = Services::with_call_limit(1);
    let policy = Policy::default();
    let make = program(include_str!("cases/resume_at_call_limit.js"));
    for format in [None, Some(Encoding::Fixed), Some(Encoding::Varint)] {
        let mut realm = Realm::new(&host, &policy);
        let ValueHandle::Object(function) = run(realm.execute_value(&make)).unwrap() else {
            panic!("missing async function");
        };
        let ValueHandle::Object(mut promise) =
            run(realm.call(function, ValueHandle::Undefined, &[])).unwrap()
        else {
            panic!("missing async result");
        };
        assert_eq!(realm.promise_result(promise).unwrap(), None);
        if let Some(format) = format {
            (realm, promise) = round_trip(&realm, &host, &policy, format, promise);
        }
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(ValueHandle::Number(7.0))
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A nested drain resumes the async body but cannot admit new guest calls
/// when the outer script and host callback already occupy the call budget.
#[test]
fn nested_resume_at_call_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    install_drain(&realm);
    check(&realm, include_str!("cases/nested_resume_at_call_limit.js"));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The last element of an aggregate settles its intrinsic capability
/// even if the reaction uses the final available language call slot.
#[test]
fn aggregate_at_job_limit() {
    for limit in [8, 9] {
        let host = Services::with_call_limit(limit);
        let realm = host.start(&Policy::default());
        install_drain(&realm);
        check(&realm, include_str!("cases/aggregate_at_job_limit.js"));
        assert!(!realm.has_unhandled_rejection().unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Closing an async iterator in a nested checkpoint must deliver the
/// result of `return()` and let the enclosing finally block run once.
#[test]
fn iterator_disposal_reaction_at_limit() {
    let host = Services::with_call_limit(4);
    let policy = Policy::default();
    let start = program(include_str!("cases/iterator_disposal_reaction_at_limit.js"));
    // Non-tail calls fill the four frames including drain().
    let checkpoint = program(include_str!(
        "cases/iterator_disposal_reaction_at_limit_2.js"
    ));
    for (settle, success) in [
        (
            include_str!("cases/iterator_disposal_reaction_at_limit_3.js"),
            true,
        ),
        (
            include_str!("cases/iterator_disposal_reaction_at_limit_4.js"),
            false,
        ),
    ] {
        let settle = program(settle);
        for ready in [false, true] {
            for encoding in [None, Some(Encoding::Fixed), Some(Encoding::Varint)] {
                let mut realm = Realm::new(&host, &policy);
                let result = run(realm.execute_owned_object(&start))
                    .unwrap()
                    .expect("missing async result");
                check(
                    &realm,
                    include_str!("cases/iterator_disposal_reaction_at_limit_5.js"),
                );
                if ready {
                    run(realm.execute(&settle)).unwrap();
                }
                let mut receiver = realm.object_handle(&result).unwrap();
                drop(result);
                if let Some(encoding) = encoding {
                    (realm, receiver) = round_trip(&realm, &host, &policy, encoding, receiver);
                }
                let result = realm.retain_object(receiver).unwrap();
                if !ready {
                    run(realm.execute(&settle)).unwrap();
                }
                install_drain(&realm);
                let drained = run(realm.execute(&checkpoint)).unwrap();
                check(
                    &realm,
                    include_str!("cases/iterator_disposal_reaction_at_limit_6.js"),
                );
                assert_eq!(drained, Value::Boolean(true));
                assert!(!run(realm.run_next_job()).unwrap());
                let outcome = realm.promise_result(realm.object_handle(&result).unwrap());
                assert!(
                    matches!(
                        (success, &outcome),
                        (true, Ok(Some(ValueHandle::Undefined)))
                            | (
                                false,
                                Err(ExecutionError::Exception(ValueHandle::Number(9.0)))
                            )
                    ),
                    "{outcome:?}"
                );
            }
        }
    }
}

/// A missing return fulfills at the limit. Calling even a built-in
/// guest-supplied return method requires room for another call.
#[test]
fn iterator_disposal_direct_at_limit() {
    let host = Services::with_call_limit(2);
    let realm = host.start(&Policy::default());
    let external = eval_object(
        &realm,
        include_str!("cases/iterator_disposal_direct_at_limit.js"),
    );
    let empty = eval_object(
        &realm,
        include_str!("cases/iterator_disposal_direct_at_limit_2.js"),
    );
    assert_eq!(
        realm.promise_result(empty).unwrap(),
        Some(ValueHandle::Undefined)
    );

    let refused = eval_object(
        &realm,
        include_str!("cases/iterator_disposal_direct_at_limit_3.js"),
    );
    let Err(ExecutionError::Exception(reason)) = realm.promise_result(refused) else {
        panic!("expected rejected disposal");
    };
    let range_error = eval_object(
        &realm,
        include_str!("cases/iterator_disposal_direct_at_limit_4.js"),
    );
    assert_eq!(
        run(realm.call(range_error, ValueHandle::Undefined, &[reason])).unwrap(),
        ValueHandle::Boolean(true)
    );
    assert_eq!(realm.promise_result(external).unwrap(), None);
}

/// A pending foreign disposal must survive restore without retaining
/// arguments the builtin ignored.
#[test]
fn iterator_disposal_snapshot_contents() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = host.start(&policy);
    let setup = program(include_str!("cases/iterator_disposal_snapshot_contents.js"));
    let disposer = run(realm.execute_owned_object(&setup)).unwrap().unwrap();
    let receiver = eval_object(
        &realm,
        include_str!("cases/iterator_disposal_snapshot_contents_2.js"),
    );
    let ignored = std::f64::consts::PI.recip();
    let ValueHandle::Object(promise) = run(realm.call(
        realm.object_handle(&disposer).unwrap(),
        ValueHandle::Object(receiver),
        &[ValueHandle::Number(ignored)],
    ))
    .unwrap() else {
        panic!("expected promise");
    };
    let mut image = Output::new(Encoding::Fixed);
    let promise = realm.retain_object(promise).unwrap();
    drop(disposer);
    let saved = realm.snapshot(&mut image).unwrap();
    let restored = run(Realm::restore(&host, &policy, &saved, &mut image.input())).unwrap();
    let promise = restored
        .restored_object(saved.object(promise.key()).unwrap())
        .unwrap();
    assert!(run(restored.run_next_job()).unwrap());
    assert_eq!(
        restored
            .promise_result(restored.object_handle(&promise).unwrap())
            .unwrap(),
        Some(ValueHandle::Undefined)
    );

    let mut input = image.input();
    while let Some(atom) = input.read().unwrap() {
        assert_ne!(
            atom,
            Atom::U64(ignored.to_bits()),
            "saved an ignored argument"
        );
    }
}

/// The foreign disposer assimilates the thenable once, preserves its
/// queue position and creates both the promise and any error in its realm.
#[test]
fn iterator_disposal_job_order() {
    let host = Services::default();
    for (success, outcome) in [(true, "fulfilled"), (false, "rejected")] {
        let realm = host.start(&Policy::default());
        check(
            &realm,
            &format!(
                include_str!("cases/iterator_disposal_job_order.js.in"),
                success = success
            ),
        );
        check(
            &realm,
            include_str!("cases/iterator_disposal_job_order_2.js"),
        );
        // Thenable assimilation, disposal, two observers and three numbered reactions.
        let jobs = 7;
        for _ in 0..jobs {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(
            &realm,
            &format!(
                include_str!("cases/iterator_disposal_job_order_3.js.in"),
                outcome = outcome
            ),
        );
    }
}

fn check_disposer_lookup(host: &Services, policy: &Policy) {
    for (lookup, normal) in [
        (include_str!("cases/check_disposer_lookup.js.in"), true),
        (include_str!("cases/check_disposer_lookup_2.js.in"), false),
    ] {
        let realm = host.start(policy);
        let disposer = eval_object(&realm, include_str!("cases/check_disposer_lookup_3.js"));
        let iterator = eval_object(
            &realm,
            &format!(
                include_str!("cases/check_disposer_lookup_4.js.in"),
                lookup = lookup,
            ),
        );
        let ValueHandle::Object(out) =
            run(realm.call(disposer, ValueHandle::Object(iterator), &[])).unwrap()
        else {
            panic!("missing result");
        };
        check(&realm, include_str!("cases/check_disposer_lookup_5.js"));
        check(&realm, include_str!("cases/check_disposer_lookup_6.js"));
        if normal {
            assert_eq!(realm.promise_result(out).unwrap(), None);
            assert!(run(realm.run_next_job()).unwrap());
            assert_eq!(
                realm.promise_result(out).unwrap(),
                Some(ValueHandle::Undefined)
            );
        } else {
            assert!(matches!(
                realm.promise_result(out),
                Err(ExecutionError::Exception(ValueHandle::Number(5.0)))
            ));
        }
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// The disposer, `Promise.resolve` and a guest constructor getter fit in
/// three language calls. Check the constructor before returning to script.
#[test]
fn iterator_disposal_constructor_at_call_limit() {
    check_disposer_lookup(&Services::with_call_limit(3), &Policy::default());
}

/// The same three calls also fit in three funded frames.
#[test]
fn iterator_disposal_constructor_at_storage_limit() {
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(3));
    check_disposer_lookup(&Services::default(), &policy);
}

/// Transparent forwarders can share one call slot. A trap getter
/// needs a new call, and a revoked proxy still throws in the job's realm.
#[test]
fn direct_job_proxy_forwarding() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = host.start(&policy);
    let chained = eval_object(&realm, include_str!("cases/direct_job_proxy_forwarding.js"));
    // One slot remains above the script and drain().
    let limited = Services::with_call_limit(3);
    let (realm, chained) = round_trip(&realm, &limited, &policy, Encoding::Fixed, chained);
    let chained = realm.retain_object(chained).unwrap();
    install_drain(&realm);
    check(
        &realm,
        include_str!("cases/direct_job_proxy_forwarding_2.js"),
    );
    assert_eq!(
        realm
            .promise_result(realm.object_handle(&chained).unwrap())
            .unwrap(),
        Some(ValueHandle::Number(7.0))
    );
    check(
        &realm,
        include_str!("cases/direct_job_proxy_forwarding_3.js"),
    );
    check(
        &realm,
        include_str!("cases/direct_job_proxy_forwarding_4.js"),
    );
    check(
        &realm,
        include_str!("cases/direct_job_proxy_forwarding_5.js"),
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Once a saturated nested drain returns, a top-level drain can settle the chain.
#[test]
fn forward_at_call_limit() {
    let host = Services::with_call_limit(2);
    for nested in ["", include_str!("cases/forward_at_call_limit.js")] {
        let realm = host.start(&Policy::default());
        install_drain(&realm);
        let chained = eval_object(&realm, include_str!("cases/forward_at_call_limit_2.js"));
        run(realm.execute(&program(nested))).unwrap();
        while run(realm.run_next_job()).unwrap() {}
        assert_eq!(
            realm.promise_result(chained).unwrap(),
            Some(ValueHandle::Number(7.0))
        );
    }
}

/// A saturated drain during a generator's finally block must leave the
/// sync iterator's reaction queued so disposal can finish at the next turn.
#[test]
fn async_from_sync_during_generator_close() {
    let limit = 8;
    let host = Services::with_call_limit(limit);
    for nested in [false, true] {
        let realm = host.start(&Policy::default());
        install_drain(&realm);
        let started = eval_object(
            &realm,
            include_str!("cases/async_from_sync_during_generator_close.js"),
        );
        while run(realm.run_next_job()).unwrap() {}
        assert!(matches!(
            realm.promise_result(started),
            Ok(Some(ValueHandle::Object(_)))
        ));
        let closing = eval_object(
            &realm,
            include_str!("cases/async_from_sync_during_generator_close_2.js"),
        );
        assert!(run(realm.run_next_job()).unwrap());
        check(
            &realm,
            include_str!("cases/async_from_sync_during_generator_close_3.js"),
        );
        if nested {
            let script_and_drain = 2;
            let callers = limit - script_and_drain;
            check(
                &realm,
                &format!(
                    include_str!("cases/async_from_sync_during_generator_close_4.js.in"),
                    callers = callers
                ),
            );
        }
        while run(realm.run_next_job()).unwrap() {}
        check(
            &realm,
            include_str!("cases/async_from_sync_during_generator_close_5.js"),
        );
        assert_eq!(
            realm.promise_result(closing).unwrap(),
            Some(ValueHandle::Undefined)
        );
    }
}

/// Even at the call limit, cleanup must prevent a retained proxy from
/// invoking a host operation after the lending scope settles.
#[test]
fn settled_lease_denies_the_host_operation() {
    for depth in [0, 5] {
        let host = Services::with_call_limit(8);
        let realm = Realm::new(&host, &Policy::default());
        run(realm.install(
            None,
            "service",
            HostBinding::Function {
                arity: 0,
                service: STOP_CALLS,
            },
        ))
        .unwrap();
        let borrow = eval_object(&realm, include_str!("cases/leased_callback.js"));
        let ValueHandle::Object(result) = run(realm.call(
            borrow,
            ValueHandle::Undefined,
            &[ValueHandle::Number(f64::from(depth))],
        ))
        .unwrap() else {
            panic!("missing scope result")
        };
        while run(realm.run_next_job()).unwrap() {}
        let finished = realm.promise_result(result);
        let refused =
            run(realm.execute(&program(include_str!("cases/leased_callback_refused.js"))));
        assert!(
            !host.stop_calls.load(Relaxed),
            "expired proxy invoked the host"
        );
        assert_eq!(refused.unwrap(), Value::Boolean(true));
        assert_eq!(finished.unwrap(), Some(ValueHandle::Undefined));
    }
}

/// Collection may release a spent target without changing checkpoint admission.
#[test]
fn collection_preserves_spent_capability_progress() {
    let host = Services::with_call_limit(64);
    let policy = Policy::default();
    let driver = program(include_str!("cases/spent_capability_drain.js"));
    for save in [false, true] {
        let realm = host.start(&policy);
        check(&realm, include_str!("cases/spent_capability_queue.js"));
        if save {
            let mut out = Output::new(Encoding::Fixed);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            install_drain(&restored);
            assert_eq!(
                run(restored.execute(&driver)).unwrap(),
                Value::Boolean(true),
                "restored"
            );
            assert!(!run(restored.run_next_job()).unwrap());
        }
        install_drain(&realm);
        assert_eq!(
            run(realm.execute(&driver)).unwrap(),
            Value::Boolean(true),
            "saved={save}"
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Refusing a smaller buffer after a native callback preserves the guest
/// result or exception and leaves its single write visible to the next turn.
#[test]
fn refused_idle_trim() {
    for throws in [false, true] {
        let host = Services {
            grow_only: Some(AtomicUsize::new(0)),
            ..Services::default()
        };
        let realm = Realm::new(&host, &Policy::permissive());
        let callee = eval_object(&realm, include_str!("cases/refuse_trim.js"));
        let result = run(realm.call(
            callee,
            ValueHandle::Undefined,
            &[ValueHandle::Boolean(throws)],
        ));
        assert!(host.refused.load(Relaxed));
        if throws {
            assert!(matches!(
                result,
                Err(ExecutionError::Exception(ValueHandle::Number(16000.0)))
            ));
        } else {
            assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
        }
        check(&realm, include_str!("cases/trim_write.js"));
    }
}
