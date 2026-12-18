//! Interactions between distinct ECMAScript globals within one running instance.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Limit, Policy, Program, Realm, RealmSetup, Resource,
    Timeout, Value, compile,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    (HeapSlots, heap_slots, $element:ty) => {
        type HeapSlots = Vec<$element>;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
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
static SETUP: RealmSetup = RealmSetup::new(None, &[]);

#[derive(Default)]
struct Services {
    pause: AtomicBool,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    call_limit: Option<usize>,
    clock: jillclimb_host::ManualClock,
}

impl Services {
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
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service, CREATE);
        self.pause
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
        self.call_limit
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
    let host = Services {
        call_limit: Some(3),
        ..Services::default()
    };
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
