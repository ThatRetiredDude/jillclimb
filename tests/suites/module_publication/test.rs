//! Replay cancellation and observation at the public module job boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use jillclimb::{
    CompileOptions, DynamicRequest, ErrorKind, ExecutionError, ExtensionHost, Fault, Goal, Host,
    Limit, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, ObjectHandle,
    Policy, Pristine, Program, Realm, Resource, SnapshotError, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Services {
    shared: bool,
    cancel_at: AtomicUsize,
    checks: AtomicUsize,
    loads: AtomicUsize,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        let at = self.cancel_at.load(Relaxed);
        at != 0 && self.checks.fetch_add(1, Relaxed) + 1 == at
    }
}

impl ExtensionHost for Services {}
impl jillclimb::ImportHost for Services {
    type Imports = jillclimb_host::AllowImports;

    fn imports(&self) -> &Self::Imports {
        &jillclimb_host::AllowImports
    }
}

jillclimb_host::implement_storage!(Services; imports);

impl ModuleLoader for Services {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    fn identity(&self, key: ModuleKey) -> Option<jillclimb::ModuleIdentity> {
        self.shared
            .then_some(jillclimb::ModuleIdentity(u64::from(key.0)))
    }

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        assert!(request.specifier().unwrap().eq("leaf".encode_utf16()));
        Ok(ModuleResolution::Module(ModuleKey(1)))
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        self.loads.fetch_add(1, Relaxed);
        let name = request.specifier().iter().copied();
        if name.clone().eq("absent".encode_utf16()) {
            return Ok(ModuleResolution::Rejected(ErrorKind::Syntax));
        }
        assert!(name.eq("dep".encode_utf16()));
        Ok(ModuleResolution::Module(ModuleKey(0)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Load {
    Sync,
    Await,
    SharedAwait,
    Throw,
    Rejected,
    LinkError,
}

struct Fixture {
    load: Load,
    start: Program<Vec<u8>>,
    again: Program<Vec<u8>>,
    effects: Program<Vec<u8>>,
    registry: [Program<Vec<u8>>; 2],
}

impl Fixture {
    fn new(load: Load) -> Self {
        let source = match load {
            Load::Sync | Load::Rejected => include_str!("cases/new.js"),
            Load::Await => include_str!("cases/new_2.js"),
            Load::SharedAwait => include_str!("cases/new_3.js"),
            Load::Throw => include_str!("cases/new_4.js"),
            Load::LinkError => include_str!("cases/new_5.js"),
        };
        let start = if matches!(load, Load::Rejected) {
            include_str!("cases/new_6.js")
        } else {
            include_str!("cases/new_7.js")
        };
        Self {
            load,
            start: program(Goal::Script, start),
            again: program(Goal::Script, include_str!("cases/new_8.js")),
            effects: program(Goal::Script, include_str!("cases/new_9.js")),
            registry: [
                program(Goal::Module, source),
                program(
                    Goal::Module,
                    if matches!(load, Load::SharedAwait) {
                        include_str!("cases/new_10.js")
                    } else {
                        include_str!("cases/new_11.js")
                    },
                ),
            ],
        }
    }

    fn settle(&self, realm: &Realm<'_, Services>, id: ObjectHandle) -> Value {
        let mut jobs = 0;
        while run(pin!(realm.run_next_job())).unwrap() {
            jobs += 1;
            assert!(jobs < 32, "jobs failed to drain");
        }
        let settled = realm.promise_result(id);
        let effects = run(pin!(realm.execute(&self.effects))).unwrap();
        match self.load {
            Load::Sync | Load::Await | Load::SharedAwait => {
                assert_eq!(effects, Value::Number(1.0));
                let value = settled.unwrap().unwrap().raw();
                assert!(matches!(value, Value::Object(_)));
                value
            }
            Load::Throw => {
                assert_eq!(effects, Value::Number(1.0));
                let Err(ExecutionError::Exception(reason)) = settled else {
                    panic!("missing throw")
                };
                assert_eq!(reason.raw(), Value::Number(17.0));
                reason.raw()
            }
            Load::Rejected | Load::LinkError => {
                assert_eq!(effects, Value::Number(0.0));
                let Err(ExecutionError::Exception(reason)) = settled else {
                    panic!("missing rejection")
                };
                assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Syntax));
                reason.raw()
            }
        }
    }

    fn queue(
        &self,
        host: &Services,
        realm: &Realm<'_, Services>,
        cached: bool,
    ) -> (ObjectHandle, Option<Value>) {
        let id = object(realm, &self.start);
        if !cached {
            return (id, None);
        }
        assert!(run(pin!(realm.run_next_module_job(&self.registry, host))).unwrap());
        let settled = self.settle(realm, id);
        (object(realm, &self.again), Some(settled))
    }

    fn host(&self) -> Services {
        Services {
            shared: matches!(self.load, Load::SharedAwait),
            ..Services::default()
        }
    }

    fn control(&self, policy: &Policy, template: &Pristine<Services>, cached: bool) -> usize {
        let host = self.host();
        let realm = Realm::from_template(&host, policy, template);
        let (id, previous) = self.queue(&host, &realm, cached);
        host.cancel_at.store(usize::MAX, Relaxed);
        assert!(run(pin!(realm.run_next_module_job(&self.registry, &host))).unwrap());
        host.cancel_at.store(0, Relaxed);
        assert_eq!(host.loads.load(Relaxed), 1 + usize::from(cached));
        let observed = self.settle(&realm, id);
        if let Some(previous) = previous {
            assert_eq!(observed, previous);
        }
        host.checks.load(Relaxed)
    }

    fn exercise(&self, policy: &Policy, template: &Pristine<Services>, cached: bool) {
        let checks = self.control(policy, template, cached);
        let mut first_retired = None;
        for cut in 1..=checks {
            let host = self.host();
            let realm = Realm::from_template(&host, policy, template);
            let (id, _) = self.queue(&host, &realm, cached);
            let deliver = || run(pin!(realm.run_next_module_job(&self.registry, &host)));
            host.cancel_at.store(cut, Relaxed);
            let result = deliver();
            host.cancel_at.store(0, Relaxed);
            assert!(
                matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))),
                "{:?} cached={cached} check {cut}/{checks} gave {result:?}",
                self.load
            );
            assert_eq!(host.checks.load(Relaxed), cut);
            let Err(ExecutionError::Fault(state)) = realm.promise_result(id) else {
                panic!("interrupted import exposed a promise")
            };
            if state == Fault::InvalidState {
                first_retired.get_or_insert(cut);
            } else {
                assert_eq!(state, Fault::Cancelled);
                assert!(first_retired.is_none());
            }
            let calls = host.loads.load(Relaxed);
            assert!(matches!(deliver(), Err(ExecutionError::Fault(e)) if e == state));
            assert_eq!(host.loads.load(Relaxed), calls);
            let mut bytes = Output::new(Encoding::Fixed);
            assert!(
                matches!(realm.snapshot(&mut bytes), Err(SnapshotError::Fault(e)) if e == state)
            );
            assert!(bytes.bytes().is_empty());
        }
        let first = first_retired.expect("missing retirement");
        assert!(first > 1, "realm retired before any mutation");
        println!(
            "fuel={:?} {:?} cached={cached} checks={checks} retired_at={first}",
            policy.limit(Resource::Fuel),
            self.load
        );
    }
}

fn program(goal: Goal, source: &str) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal,
        strict: false,
    };
    run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap()
}

fn object(realm: &Realm<'_, Services>, code: &Program<Vec<u8>>) -> ObjectHandle {
    let Some(id) = run(pin!(realm.execute_object(code))).unwrap() else {
        panic!("missing object")
    };
    id
}

/// A second thread cannot inspect or run the same job during a callback.
/// A cancellation signaled before callback return withholds the result.
#[test]
fn pending_inspection_is_exclusive_until_return() {
    let trigger = program(
        Goal::Script,
        include_str!("cases/pending_inspection_is_exclusive_until_return.js"),
    );
    let registry = [program(
        Goal::Module,
        include_str!("cases/pending_inspection_is_exclusive_until_return_2.js"),
    )];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let promise = object(&realm, &trigger);
        for cancel in [false, true] {
            let result = realm.pending_module(|request| {
                thread::scope(|scope| {
                    scope.spawn(|| {
                        assert!(matches!(
                            realm.pending_module(|_| ()),
                            Err(ExecutionError::Busy)
                        ));
                        assert!(matches!(
                            realm.promise_result(promise),
                            Err(ExecutionError::Busy)
                        ));
                        assert!(matches!(
                            run(pin!(realm.run_next_module_job(&registry, &host))),
                            Err(ExecutionError::Busy)
                        ));
                        if cancel {
                            host.cancel_at.store(1, Relaxed);
                        }
                    });
                });
                request.specifier().to_vec()
            });
            host.cancel_at.store(0, Relaxed);
            if cancel {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
                assert!(matches!(
                    run(pin!(realm.run_next_module_job(&registry, &host))),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
            } else {
                let specifier = result.unwrap().unwrap();
                assert!(specifier.into_iter().eq("dep".encode_utf16()));
                assert_eq!(realm.promise_result(promise).unwrap(), None);
            }
            assert_eq!(host.loads.load(Relaxed), 0);
        }
    }
}

/// Inspecting a promise leaves guest credit unchanged through two restorations.
#[test]
fn inspection_after_restore() {
    let scripts = [
        include_str!("cases/pending_inspection_is_exclusive_until_return.js"),
        include_str!("cases/inspection_after_restore.js"),
        include_str!("cases/inspection_after_restore_2.js"),
        include_str!("cases/inspection_after_restore_3.js"),
    ]
    .map(|s| program(Goal::Script, s));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let roots = scripts
            .each_ref()
            .map(|p| run(realm.execute_owned_object(p)).unwrap().unwrap());
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut image = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut image).unwrap();
            let spent = checkpoint.budget().used(Resource::Fuel);
            let mut limits = policy.clone();
            limits.set(Resource::Fuel, Limit::Finite(spent));
            let restored = run(pin!(Realm::restore(
                &host,
                &limits,
                &checkpoint,
                &mut image.input()
            )))
            .unwrap();
            let [pending, success, rejected, ordinary] = roots.each_ref().map(|root| {
                restored
                    .restored_object(checkpoint.object(root.key()).unwrap())
                    .unwrap()
            });
            let check = || {
                let mut after = Output::new(encoding);
                let saved = restored.snapshot(&mut after).unwrap();
                assert_eq!(saved.budget().used(Resource::Fuel), spent);
                assert_eq!(image.bytes(), after.bytes());
                saved
            };
            assert_eq!(
                restored
                    .promise_result(restored.object_handle(&pending).unwrap())
                    .unwrap(),
                None
            );
            check();
            assert_eq!(
                restored
                    .promise_result(restored.object_handle(&success).unwrap())
                    .unwrap(),
                Some(ValueHandle::Number(9.0))
            );
            check();
            assert!(matches!(
                restored.promise_result(restored.object_handle(&rejected).unwrap()),
                Err(ExecutionError::Exception(v)) if v.raw().same_value(Value::Number(-0.0))
            ));
            check();
            assert!(matches!(
                restored.promise_result(restored.object_handle(&ordinary).unwrap()),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
            let saved = check();
            let again = run(pin!(Realm::restore(
                &host,
                &policy,
                &saved,
                &mut image.input()
            )))
            .unwrap();
            let copied = again
                .restored_object(saved.object(success.key()).unwrap())
                .unwrap();
            for (r, success) in [(&restored, &success), (&again, &copied)] {
                assert_eq!(
                    r.promise_result(r.object_handle(success).unwrap()).unwrap(),
                    Some(ValueHandle::Number(9.0))
                );
                assert!(r.pending_module(|_| ()).unwrap().is_some());
            }
        }
    }
}

/// A one-shot cancellation latches before mutation and retires the realm
/// once state may have changed. No intermediate delivery can be saved,
/// including when an importer waits for a shared async dependency.
#[test]
fn cancellation_withholds_every_delivery_path() {
    let fixtures = [
        Load::Sync,
        Load::Await,
        Load::SharedAwait,
        Load::Throw,
        Load::Rejected,
        Load::LinkError,
    ]
    .map(Fixture::new);
    for policy in [Policy::default(), Policy::permissive()] {
        let template = run(Pristine::new(&Services::default(), &policy)).unwrap();
        for fixture in &fixtures {
            fixture.exercise(&policy, &template, false);
            if matches!(
                fixture.load,
                Load::Sync | Load::Await | Load::SharedAwait | Load::Throw
            ) {
                fixture.exercise(&policy, &template, true);
            }
        }
    }
}
