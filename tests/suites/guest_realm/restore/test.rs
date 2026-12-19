//! Public restore of multiple ECMAScript globals in one running instance.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use jillclimb::{
    Atom, Budget, Capability, Checkpoint, CompileOptions, ExecutionError, ExtensionHost,
    ExtensionId, Fault, Host, HostBinding, HostDispatch, HostResult, Limit, Policy, Realm,
    RealmSetup, Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter,
    Timeout, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const CHILD: ExtensionId = ExtensionId::new(10);
const SIGNAL: ExtensionId = ExtensionId::new(11);
static SETUP: RealmSetup = RealmSetup::new(
    None,
    &[(
        "signal",
        HostBinding::Function {
            arity: 0,
            service: SIGNAL,
        },
    )],
);

#[derive(Default)]
struct Services {
    grant: AtomicBool,
    revoke_on_imports: AtomicBool,
    signals: AtomicU32,
    clock: jillclimb_host::ManualClock,
}

impl Services {
    fn start(&self, policy: &Policy) -> Realm<'_, Self> {
        self.grant.store(true, Relaxed);
        let realm = Realm::new(self, policy);
        run(realm.install(
            None,
            "child",
            HostBinding::Function {
                arity: 0,
                service: CHILD,
            },
        ))
        .unwrap();
        realm
    }
}

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(self.grant.load(Relaxed))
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
        false
    }
}

impl jillclimb::ClockHost<TryReserveError> for Services {
    type Clock = jillclimb_host::ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

impl jillclimb::ImportHost for Services {
    type Imports = jillclimb::NoImports;

    fn imports(&self) -> &Self::Imports {
        if self.revoke_on_imports.load(Relaxed) {
            self.grant.store(false, Relaxed);
        }
        &jillclimb::NoImports
    }
}

jillclimb_host::implement_storage!(Services; clock, realms, scripts, imports);

impl ExtensionHost for Services {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, id, _) = request.into_parts();
        if id == CHILD {
            return Ok(Some(HostResult::CreateRealm(&SETUP)));
        }
        assert_eq!(id, SIGNAL);
        host.signals.fetch_add(1, Relaxed);
        Ok(Some(HostResult::Return(jillclimb::Immediate::Number(42.0))))
    }
}

/// Simulate revocation by the final host callback before publication.
struct RevokeAtEnd<'a> {
    reader: Input<'a>,
    grant: &'a AtomicBool,
    failure: Option<io::ErrorKind>,
}

impl SnapshotReader for RevokeAtEnd<'_> {
    type Error = io::Error;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let value = self.reader.read()?;
        if value.is_none() {
            self.grant.store(false, Relaxed);
            if let Some(kind) = self.failure {
                return Err(kind.into());
            }
        }
        Ok(value)
    }
}

fn eval(
    realm: &Realm<'_, Services>,
    source: &str,
) -> Result<Value, ExecutionError<TryReserveError>> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program))
}

fn eval_owned_object<'r>(
    realm: &'r Realm<'_, Services>,
    source: &str,
) -> jillclimb::OwnedObject<'r> {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute_owned_object(&code))
        .unwrap()
        .expect("expected an object")
}

fn atoms(out: &Output) -> Vec<Atom> {
    let mut reader = out.input();
    let mut fields = Vec::new();
    while let Some(field) = reader.read().unwrap() {
        fields.push(field);
    }
    fields
}

fn replace_atom(fields: &[Atom], encoding: Encoding, at: usize, replacement: Atom) -> Output {
    assert_ne!(fields[at], replacement);
    let mut image = Output::new(encoding);
    for (index, &field) in fields.iter().enumerate() {
        image
            .write(if index == at { replacement } else { field })
            .unwrap();
    }
    image
}

/// A borrowed async-generator method owns each request. A return at
/// yield awaits inside the body, while a cold return drains in the caller.
#[test]
fn borrowed_async_generator_requests() {
    let setup = include_str!("cases/borrowed_async_generator_requests_setup.js");
    let resume = include_str!("cases/borrowed_async_generator_requests_resume.js");
    let release = include_str!("cases/borrowed_async_generator_requests_release.js");
    let host = Services::default();
    let policy = Policy::default();
    for encoding in [None, Some(Encoding::Fixed), Some(Encoding::Varint)] {
        let mut realm = host.start(&policy);
        for (source, jobs, trace) in [
            (setup, 6, 123.0),
            (resume, 1, 1234.0),
            (release, 1, 1234.0),
            ("", 8, 123_456_789.0),
        ] {
            if !source.is_empty() {
                eval(&realm, source).unwrap();
            }
            if let Some(format) = encoding {
                let mut image = Output::new(format);
                let checkpoint = realm.snapshot(&mut image).unwrap();
                realm = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut image.input(),
                ))
                .unwrap();
            }
            for n in 0..jobs {
                assert!(run(realm.run_next_job()).unwrap(), "job {n} before {trace}");
            }
            assert_eq!(
                eval(&realm, include_str!("cases/read_trace.js")).unwrap(),
                Value::Number(trace)
            );
            assert_eq!(
                eval(&realm, include_str!("cases/read_checks.js")).unwrap(),
                Value::Boolean(true)
            );
        }
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Each adopt closure owns its proxy argument array, even if the list moves
/// before disposal in a third global.
#[test]
fn adopted_callback_realms() {
    adopted_callbacks(
        "DisposableStack",
        include_str!("cases/adopted_callback_realms.js"),
        1,
        include_str!("cases/adopted_callback_realms_2.js"),
    );
}

/// The next adoption must enter its own registration realm after an await,
/// then return to the disposing realm to settle the outer promise.
#[test]
fn async_adopted_callback_realms() {
    adopted_callbacks(
        "AsyncDisposableStack",
        include_str!("cases/async_adopted_callback_realms.js"),
        4,
        include_str!("cases/async_adopted_callback_realms_2.js"),
    );
}

fn adopted_callbacks(name: &str, dispose: &str, jobs: usize, inspect: &str) {
    let setup = format!(
        include_str!("cases/adopted_callbacks_setup.js.in"),
        name = name,
        dispose = dispose
    );
    compare_restored_jobs(&setup, jobs, inspect);
}

/// Revocation erases a callback's target after two jobs capture its
/// realm. A dormant reaction selects a different realm when it settles.
#[test]
fn captured_job_realms() {
    let setup = include_str!("cases/captured_job_realms_setup.js");
    compare_restored_jobs(setup, 9, include_str!("cases/captured_job_realms.js"));
}

/// Without a handler the capability callback runs directly. Its proxy trap
/// must not receive an argument array from the foreign source promise.
#[test]
fn handlerless_reaction_realms() {
    let setup = include_str!("cases/handlerless_reaction_realms_setup.js");
    compare_restored_jobs(
        setup,
        7,
        include_str!("cases/handlerless_reaction_realms.js"),
    );
}

/// Linking a ready job caches the foreign target realm of a local proxy.
/// That restore-only cache must not change the cost of automatic collection.
#[test]
fn restored_proxy_collection_fuel() {
    let policy = Policy::permissive();
    let host = Services::default();
    let original = host.start(&policy);
    let setup = include_str!("cases/restored_proxy_collection_setup.js");
    let proxy = eval_owned_object(&original, setup);
    let mut out = Output::new(Encoding::Fixed);
    let saved = original.snapshot(&mut out).unwrap();
    let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
    let copy = restored
        .restored_object(saved.object(proxy.key()).unwrap())
        .unwrap();
    for (realm, handle) in [(&original, &proxy), (&restored, &copy)] {
        let before = Value::Object(handle.get().unwrap());
        let churn = include_str!("cases/restored_proxy_collection_churn.js");
        let after = eval(realm, churn).unwrap();
        // Reclaiming the earlier object moves the proxy on both branches.
        assert_ne!(before, after);
        assert_eq!(Value::Object(handle.get().unwrap()), after);
        assert!(realm.has_ready_job().unwrap());
    }
    assert_eq!(
        original.used(Resource::Fuel).unwrap(),
        restored.used(Resource::Fuel).unwrap()
    );
}

/// Queued jobs retain aliased views and the callee realm across both codecs.
/// Resizing in a conversion changes live bounds without shifting a negative offset.
#[test]
fn borrowed_index_jobs() {
    let setup = include_str!("cases/borrowed_index_jobs_setup.js");
    let inspect = include_str!("cases/borrowed_index_jobs_inspect.js");
    compare_restored_jobs(setup, 4, inspect);
}

/// A queued closure needs its retained code, `BigInt` key and shared identity
/// between two private buffer views after the stores and heap are restored.
#[test]
fn queued_job_updates_aliased_bigint_views() {
    let setup = include_str!("cases/queued_job_updates_aliased_bigint_views_setup.js");
    let inspect = include_str!("cases/queued_job_updates_aliased_bigint_views_inspect.js");
    compare_restored_jobs(setup, 1, inspect);
}

fn compare_restored_jobs(setup: &str, count: usize, inspect: &str) {
    let finish = |realm: &Realm<'_, Services>| {
        for _ in 0..count {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(realm, inspect).unwrap(), Value::Boolean(true));
        let mut out = Output::new(Encoding::Fixed);
        (realm.snapshot(&mut out).unwrap(), out)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        let images = [Encoding::Fixed, Encoding::Varint].map(|format| {
            let mut out = Output::new(format);
            (live.snapshot(&mut out).unwrap(), out)
        });
        let (completed, expected) = finish(&live);
        for (checkpoint, image) in images {
            let other = Services::default();
            other.grant.store(true, Relaxed);
            let restored = run(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            let (after, output) = finish(&restored);
            assert!(
                output.bytes() == expected.bytes(),
                "restored jobs changed the final image"
            );
            assert_eq!(after.budget().policy(), completed.budget().policy());
            for &resource in Resource::ALL {
                assert_eq!(
                    after.budget().used(resource),
                    completed.budget().used(resource)
                );
            }
        }
    }
}

/// Cross-realm guest references, distinct intrinsic tables and suspended
/// closures must retain their owners after restore through either codec.
#[test]
fn crossed_state() {
    let setup = include_str!("cases/crossed_state_setup.js");
    let inspect = include_str!("cases/crossed_state_inspect.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for format in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(format);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let other = Services::default();
            other.grant.store(true, Relaxed);
            let restored = run(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(eval(&restored, inspect).unwrap(), Value::Boolean(true));
        }
        assert_eq!(eval(&live, inspect).unwrap(), Value::Boolean(true));
    }
}

/// Restore needs a current secondary grant, including at end of input.
/// Aliases of a secondary service stay unbound until explicitly rebound.
#[test]
fn authority_at_admission_and_publication() {
    let policy = Policy::permissive();
    let host = Services::default();
    let realm = host.start(&policy);
    let code = run(compile(
        &Local,
        include_str!("cases/authority_at_admission_and_publication.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let Some(id) = run(realm.execute_object(&code)).unwrap() else {
        panic!("expected child service");
    };
    let service = realm.retain_object(id).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let other = Services::default();
    for grant in [false, true] {
        other.grant.store(grant, Relaxed);
        let mut reader = RevokeAtEnd {
            reader: out.input(),
            grant: &other.grant,
            failure: None,
        };
        let error = run(Realm::restore(&other, &policy, &checkpoint, &mut reader));
        assert!(matches!(
            error,
            Err(SnapshotError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        assert!(!other.grant.load(Relaxed));
    }
    // Sampling an unrelated grant can revoke the child after EOF.
    other.grant.store(true, Relaxed);
    other.revoke_on_imports.store(true, Relaxed);
    assert!(matches!(
        run(Realm::restore(
            &other,
            &policy,
            &checkpoint,
            &mut out.input()
        )),
        Err(SnapshotError::Fault(Fault::MissingCapability(
            Capability::SecondaryRealms
        )))
    ));
    other.revoke_on_imports.store(false, Relaxed);
    other.grant.store(true, Relaxed);
    let denied = run(Realm::restore(
        &other,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert!(matches!(
        eval(
            &denied,
            include_str!("cases/authority_at_admission_and_publication_2.js")
        ),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
    let allowed = run(Realm::restore(
        &other,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let id = allowed
        .restored_object(checkpoint.object(service.key()).unwrap())
        .unwrap();
    allowed
        .bind_function(allowed.object_handle(&id).unwrap(), Some(SIGNAL))
        .unwrap();
    assert_eq!(
        eval(
            &allowed,
            include_str!("cases/authority_at_admission_and_publication_3.js")
        )
        .unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(other.signals.load(Relaxed), 2);
    assert_eq!(host.signals.load(Relaxed), 0);
}

/// A failing EOF callback can also revoke the secondary realm grant. Preserve
/// the codec error, require a fresh grant on retry and retain cross-realm aliases.
#[test]
fn failed_eof_precedes_final_grant_check() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(
            &live,
            include_str!("cases/failed_eof_precedes_final_grant_check.js"),
        )
        .unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let saved = live.snapshot(&mut out).unwrap();
            let mut failing = RevokeAtEnd {
                reader: out.input(),
                grant: &host.grant,
                failure: Some(io::ErrorKind::InvalidData),
            };
            assert!(matches!(
                run(Realm::restore(&host, &policy, &saved, &mut failing)),
                Err(SnapshotError::Codec(error)) if error.kind() == io::ErrorKind::InvalidData
            ));
            assert!(matches!(
                run(Realm::restore(&host, &policy, &saved, &mut out.input())),
                Err(SnapshotError::Fault(Fault::MissingCapability(
                    Capability::SecondaryRealms
                )))
            ));
            host.grant.store(true, Relaxed);
            let retry = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
            assert_eq!(
                eval(
                    &retry,
                    include_str!("cases/failed_eof_precedes_final_grant_check_2.js")
                )
                .unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(
                eval(
                    &live,
                    include_str!("cases/failed_eof_precedes_final_grant_check_3.js")
                )
                .unwrap(),
                Value::Number(40.0)
            );
        }
    }
}

/// Generators, mapped parameters, poison accessors and Intl fallback
/// symbols must retain their owner across globals.
#[test]
fn malformed_realm_links() {
    let policy = Policy::permissive();
    let host = Services::default();
    let live = host.start(&policy);
    let source = include_str!("cases/malformed_realm_links.js");
    assert_eq!(eval(&live, source).unwrap(), Value::Boolean(true));

    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = live.snapshot(&mut out).unwrap();
    let fields = atoms(&out);
    let [Atom::U32(version), Atom::U8(1), ..] = *fields.as_slice() else {
        panic!("expected a secondary snapshot");
    };
    let mut owners = Vec::new();
    let mut argument_owners = Vec::new();
    let mut fallbacks = Vec::new();
    for (index, record) in fields.windows(6).enumerate() {
        // Secondary object, owning realm, extensibility, prototype, brand.
        if let [
            Atom::U8(91),
            Atom::U32(_),
            Atom::U8(1),
            Atom::U8(1),
            Atom::U32(_),
            Atom::U8(brand),
        ] = record
        {
            match *brand {
                40 => owners.push(index + 1),
                22 => argument_owners.push(index + 1),
                84 => fallbacks.push(index + 6),
                _ => {}
            }
        }
    }
    let [first, second] = *owners.as_slice() else {
        panic!("expected both generator records");
    };
    assert_ne!(fields[first], fields[second]);

    let &[mapped, unmapped] = argument_owners.as_slice() else {
        panic!("expected two arguments objects")
    };
    assert_ne!(fields[mapped], fields[unmapped]);

    // Immutable symbols with matching descriptions still have distinct owners.
    let &[left, right] = fallbacks.as_slice() else {
        panic!("expected two secondary Intl records")
    };
    assert_ne!(fields[left], fields[right]);

    for (at, value) in [
        (left, fields[right]),
        (right, fields[left]),
        (mapped, fields[unmapped]),
        (unmapped, fields[mapped]),
        (0, Atom::U32(version + 1)),
        (1, Atom::U8(0)),
        (1, Atom::U8(2)),
        (first, fields[second]),
        (second, fields[first]),
    ] {
        let changed = replace_atom(&fields, Encoding::Varint, at, value);
        let result = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut changed.input(),
        ));
        if at == 0 {
            assert!(matches!(result, Err(SnapshotError::Version)));
        } else if at == 1 {
            let expected = if value == Atom::U8(0) {
                SnapshotRecordError::RealmFlag
            } else {
                SnapshotRecordError::Flag
            };
            assert!(matches!(result, Err(SnapshotError::Record(error)) if error == expected));
        } else {
            assert!(
                matches!(result, Err(SnapshotError::Invalid)),
                "field {at}, error {:?}",
                result.err()
            );
        }
    }
    let retry = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert_eq!(
        eval(&retry, include_str!("cases/malformed_realm_links_2.js")).unwrap(),
        Value::Boolean(true)
    );
}

/// Direct eval uses its caller's private brand even after restore.
/// Indirect eval in either realm has no access to those private names.
#[test]
fn private_names_follow_the_eval_caller() {
    let setup = include_str!("cases/private_names_follow_the_eval_caller_setup.js");
    let check = |realm: &Realm<'_, Services>| {
        for probe in [
            include_str!("cases/private_names_follow_the_eval_caller.js"),
            include_str!("cases/private_names_follow_the_eval_caller_2.js"),
            include_str!("cases/private_names_follow_the_eval_caller_3.js"),
            include_str!("cases/private_names_follow_the_eval_caller_4.js"),
            include_str!("cases/private_names_follow_the_eval_caller_5.js"),
        ] {
            assert_eq!(eval(realm, probe).unwrap(), Value::Boolean(true), "{probe}");
        }
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(&live, setup).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            check(&restored);
        }
        check(&live);
    }
}

/// A foreign async closure retains its caller's live parameter map while
/// awaiting a shared-memory notification. Restore before and after queuing
/// the wakeup must preserve both the captured value and a detached index.
#[test]
fn borrowed_wait_and_mapped_parameter() {
    let setup = include_str!("cases/borrowed_wait_and_mapped_parameter_setup.js");
    let wake = include_str!("cases/borrowed_wait_and_mapped_parameter_wake.js");
    let observe = include_str!("cases/borrowed_wait_and_mapped_parameter_observe.js");
    let finish = |realm: &Realm<'_, Services>, pending| {
        if pending {
            assert_eq!(eval(realm, wake).unwrap(), Value::Boolean(true));
        }
        for _ in 0..2 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(realm, observe).unwrap(), Value::Boolean(true));
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for pending in [true, false] {
            if !pending {
                assert_eq!(eval(&live, wake).unwrap(), Value::Boolean(true));
            }
            for format in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(format);
                let checkpoint = live.snapshot(&mut out).unwrap();
                let copy = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                finish(&copy, pending);
            }
        }
        finish(&live, false);
    }
}

/// Restore counts two generator requests, one timer and one ready reaction.
/// Firing replaces the timer with two reactions, taking one more slot.
#[test]
fn timeout_and_reactions_share_the_restored_job_limit() {
    let setup = include_str!("cases/timeout_and_reactions_share_the_restored_job_limit_setup.js");
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(5));
        let host = Services::default();
        host.clock.set(40);
        let live = host.start(&policy);
        eval(&live, setup).unwrap();
        host.clock.set(42);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut image = Output::new(encoding);
            let checkpoint = live.snapshot(&mut image).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 4);
            let restore = |limit| {
                let mut tighter = policy.clone();
                tighter.set(Resource::Jobs, Limit::Finite(limit));
                run(Realm::restore(
                    &host,
                    &tighter,
                    &checkpoint,
                    &mut image.input(),
                ))
            };
            assert!(matches!(
                restore(3),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            assert!(matches!(
                run(restore(4).unwrap().poll_timeout()),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            let restored = restore(5).unwrap();
            assert_eq!(run(restored.poll_timeout()).unwrap(), Timeout::Fired);
            let fired = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(fired.budget().used(Resource::Jobs), 5);
            for _ in 0..7 {
                assert!(run(restored.run_next_job()).unwrap());
            }
            assert!(!run(restored.run_next_job()).unwrap());
            assert_eq!(
                eval(
                    &restored,
                    include_str!("cases/timeout_and_reactions_share_the_restored_job_limit.js")
                )
                .unwrap(),
                Value::Boolean(true)
            );
            let end = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(end.budget().used(Resource::Jobs), 0);
        }
    }
}

/// A pending wait can share a foreign buffer, but its intrinsic resolver
/// belongs to the same realm as its promise, with or without a deadline.
#[test]
fn waiter_resolver_owners() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.clock.set(0);
        let live = host.start(&policy);
        eval(&live, include_str!("cases/waiter_resolver_owners.js")).unwrap();
        let mut original = Output::new(Encoding::Fixed);
        let checkpoint = live.snapshot(&mut original).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);
        let fields = atoms(&original);
        let mut owners = Vec::new();
        for (index, record) in fields.windows(7).enumerate() {
            // Secondary object header, then PromiseFunction::Resolve.
            if matches!(
                record,
                [
                    Atom::U8(91),
                    Atom::U32(_),
                    Atom::U8(1),
                    Atom::U8(1),
                    Atom::U32(_),
                    Atom::U8(15),
                    Atom::U8(0)
                ]
            ) {
                owners.push(index + 1);
            }
        }
        let [first, second] = *owners.as_slice() else {
            panic!("expected two secondary wait resolvers");
        };
        assert_ne!(fields[first], fields[second]);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for (at, replacement) in [(first, second), (second, first)] {
                let changed = replace_atom(&fields, encoding, at, fields[replacement]);
                let result = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut changed.input(),
                ));
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
            let mut saved = Output::new(encoding);
            let checkpoint = live.snapshot(&mut saved).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let subscribe = include_str!("cases/waiter_resolver_owners_subscribe.js");
            assert_eq!(eval(&restored, subscribe).unwrap(), Value::Boolean(true));
            host.clock.set(1);
            assert_eq!(run(restored.poll_timeout()).unwrap(), Timeout::Fired);
            assert!(run(restored.run_next_job()).unwrap());
            assert!(run(restored.run_next_job()).unwrap());
            assert!(!run(restored.run_next_job()).unwrap());
            assert_eq!(
                eval(&restored, include_str!("cases/waiter_resolver_owners_2.js")).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

/// Each table and its global scope must refer back to one another.
/// Child closures and branded roots require the same owner as their scope or table.
#[test]
fn reciprocal_realm_links() {
    use Atom::{U8, U32};

    let setup = include_str!("cases/reciprocal_realm_links_setup.js");
    let inspect = include_str!("cases/reciprocal_realm_links_inspect.js");
    let policy = Policy::default();
    let host = Services::default();
    let live = host.start(&policy);
    let first = eval_owned_object(&live, setup);
    assert_eq!(eval(&live, inspect).unwrap(), Value::Boolean(true));

    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = live.snapshot(&mut out).unwrap();
    let first = first.get().unwrap();
    let mut fields = atoms(&out);
    let mut tables = Vec::new();
    let mut functions = Vec::new();
    for (index, record) in fields.windows(6).enumerate() {
        match record {
            // Table marker and the start of the populated roots.
            [U8(90), U32(_), U8(0), U8(1), U32(_), U8(0)] => tables.push(index),
            // Secondary guest function. Code and scope follow the tag.
            [U8(91), U32(_), U8(1), U8(1), U32(_), U8(12)] => functions.push(index),
            _ => {}
        }
    }
    let [a, b] = *tables.as_slice() else {
        panic!("expected two secondary tables")
    };
    let [f, g] = *functions.as_slice() else {
        panic!("expected two secondary closures")
    };
    let global = [U8(16), fields[f + 1], U8(0)];
    let mut globals = fields.windows(3).enumerate();
    let (scope, _) = globals.find(|(_, record)| **record == global).unwrap();
    assert!(!globals.any(|(_, record)| record == global));
    for (at, replacement) in [
        (a + 1, U32(0)),             // Primary scope has no secondary table.
        (b + 1, fields[a + 1]),      // Duplicate global scope.
        (scope + 1, fields[g + 1]),  // Scope claims a different valid table.
        (scope + 2, U8(1)),          // Global scope has no function binding.
        (a + 4, fields[b + 4]),      // Same brand, foreign table.
        (a + 10, fields[a + 4]),     // Same owner, duplicate ordinary root.
        (a + 7, U32(first.index())), // Same owner, incorrect callable brand.
        (f + 1, U32(u32::MAX)),      // Nonexistent owner.
        (f + 1, fields[g + 1]),      // Valid owner, wrong captured realm.
        (f + 8, fields[g + 8]),      // Foreign capture, original owner.
    ] {
        let image = replace_atom(&fields, Encoding::Varint, at, replacement);
        let result = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut image.input(),
        ));
        if at == scope + 1 || (at == f + 1 && replacement == U32(u32::MAX)) {
            assert!(
                matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ),
                "field {at}, error {:?}",
                result.err()
            );
        } else {
            assert!(
                matches!(result, Err(SnapshotError::Invalid)),
                "field {at}, error {:?}",
                result.err()
            );
        }
    }
    // A lexical child of the primary is valid in isolation, but cannot
    // stand in for a global already named by a secondary table.
    fields[scope] = U8(0);
    let lexical = replace_atom(&fields, Encoding::Varint, scope + 1, U32(0));
    assert!(matches!(
        run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut lexical.input()
        )),
        Err(SnapshotError::Invalid)
    ));
    let restored = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert_eq!(eval(&restored, inspect).unwrap(), Value::Boolean(true));
}

/// A finally block can suspend a cross-realm return. On restore the pending
/// value keeps its identity while completion uses the new resuming method's realm.
#[test]
fn generator_resumer_can_change_after_restore() {
    let setup = include_str!("cases/generator_resumer_can_change_after_restore_setup.js");
    let finish = include_str!("cases/generator_resumer_can_change_after_restore_finish.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for format in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(format);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(eval(&restored, finish).unwrap(), Value::Boolean(true));
        }
        assert_eq!(eval(&live, finish).unwrap(), Value::Boolean(true));
    }
}

/// A saved charge mismatch and a tighter host ceiling fail separately.
/// Neither publishes a realm or prevents retry with the original checkpoint.
#[test]
fn inconsistent_accounting_and_exhaustion_have_distinct_causes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(
            &live,
            include_str!("cases/inconsistent_accounting_and_exhaustion_have_distinct_causes.js"),
        )
        .unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = live.snapshot(&mut output).unwrap();
            let saved = checkpoint.budget();
            let mut inflated = Budget::new(saved.policy());
            for &resource in Resource::ALL {
                inflated
                    .charge(&host, resource, saved.used(resource))
                    .unwrap();
            }
            inflated.charge(&host, Resource::MemoryBytes, 1).unwrap();
            let bad = Checkpoint::from_trusted_parts(&host, &inflated, checkpoint.bytes()).unwrap();
            let Err(error) = run(Realm::restore(&host, &policy, &bad, &mut output.input())) else {
                panic!("mismatched memory charge published a realm");
            };
            let cause = SnapshotRecordError::Usage(Resource::MemoryBytes);
            assert!(matches!(error, SnapshotError::Record(record) if record == cause));
            assert_eq!(error.source().unwrap().downcast_ref(), Some(&cause));

            let mut tight = policy.clone();
            tight.set(Resource::MemoryBytes, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &host,
                    &tight,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Exhausted(
                    Resource::MemoryBytes
                )))
            ));
            let retry = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(
                eval(&retry, include_str!("cases/read_keep.js")).unwrap(),
                Value::Number(42.0)
            );
            assert_eq!(
                eval(&live, include_str!("cases/read_keep.js")).unwrap(),
                Value::Number(42.0)
            );
        }
    }
}

/// `ClassDefinitionEvaluation` supplies a built-in for the default constructor.
/// Only it enters the callee realm before reading `newTarget.prototype`.
#[test]
fn default_constructor_prototype_realm() {
    let setup = include_str!("cases/default_constructor_prototype_realm_setup.js");
    let inspect = include_str!("cases/default_constructor_prototype_realm_inspect.js");
    compare_restored_jobs(setup, 0, inspect);
}

/// A resolver can revoke secondary realms after EOF. The final grant
/// check must still prevent publication.
#[test]
fn recheck_grant_after_function_resolution() {
    let policy = Policy::default();
    let host = Services::default();
    let live = host.start(&policy);
    let keys = [
        jillclimb::HostFunctionKey(11),
        jillclimb::HostFunctionKey(12),
    ];
    for (name, key) in ["notify", "other"].into_iter().zip(keys) {
        run(live.install(
            None,
            name,
            HostBinding::KeyedFunction {
                arity: 0,
                service: SIGNAL,
                key,
            },
        ))
        .unwrap();
    }
    eval(
        &live,
        include_str!("cases/failed_eof_precedes_final_grant_check.js"),
    )
    .unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = live.snapshot(&mut out).unwrap();
    // If EOF itself withdraws the grant, no later keyed lookup may run.
    let mut revoked = RevokeAtEnd {
        reader: out.input(),
        grant: &host.grant,
        failure: None,
    };
    let mut lookups = 0;
    assert!(matches!(
        run(Realm::restore_with_functions(
            &host,
            &policy,
            &saved,
            &mut revoked,
            |_| {
                lookups += 1;
                Ok(Some(SIGNAL))
            }
        )),
        Err(SnapshotError::Fault(Fault::MissingCapability(
            Capability::SecondaryRealms
        )))
    ));
    assert_eq!(lookups, 0);
    host.grant.store(true, Relaxed);
    assert!(matches!(
        run(Realm::restore_with_functions(
            &host,
            &policy,
            &saved,
            &mut out.input(),
            |requested| {
                assert!(keys.contains(&requested));
                lookups += 1;
                // A second callback could hide the first withdrawal.
                host.grant.store(lookups > 1, Relaxed);
                Ok(Some(SIGNAL))
            }
        )),
        Err(SnapshotError::Fault(Fault::MissingCapability(
            Capability::SecondaryRealms
        )))
    ));
    assert_eq!(lookups, 1);
    host.grant.store(true, Relaxed);
    let mut retried = Vec::new();
    let retry = run(Realm::restore_with_functions(
        &host,
        &policy,
        &saved,
        &mut out.input(),
        |requested| {
            assert!(keys.contains(&requested));
            assert!(!retried.contains(&requested));
            retried.push(requested);
            Ok(Some(SIGNAL))
        },
    ))
    .unwrap();
    assert_eq!(retried.len(), keys.len());
    assert_eq!(
        eval(
            &retry,
            include_str!("cases/failed_eof_precedes_final_grant_check_2.js")
        )
        .unwrap(),
        Value::Boolean(true)
    );
}
