//! Checkpoint the import FIFO across synchronous and asynchronous module evaluations.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb::{
    AdapterSource, CapturedCheckpoint, Checkpoint, CompileOptions, DynamicRequest, ErrorKind,
    ExecutionError, ExtensionHost, Goal, Host, ImportHost, ModuleError, ModuleIdentity, ModuleKey,
    ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, Realm, Resource,
    Value, ValueHandle, compile,
};
use jillclimb_fixture_text::{Input, Text};
use jillclimb_host::{AllowImports, Local, ScriptGrant, run};
use jillclimb_snapshot_examples::{Encoding, Output};

use Services::{Adapter, Loader};

const TAIL: &str = include_str!("cases/adapter_tail.raw.js");
const SETTLE: &str = include_str!("cases/adapter_settle.raw.js");

enum Services {
    Loader,
    Adapter,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Services {}

impl ImportHost for Services {
    const IMPORT_TYPE: bool = true;
    type Imports = AllowImports;

    fn imports(&self) -> &Self::Imports {
        &AllowImports
    }
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        ScriptGrant::select(matches!(self, Adapter))
    }
}

jillclimb_host::implement_storage!(Services; imports, scripts);

impl ModuleLoader for Services {
    const STATIC_IMPORT_ATTRIBUTES: &'static [&'static str] = &["type"];
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, slots: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(slots)
    }

    async fn resolve(
        &self,
        from: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        if from == ModuleKey(0) {
            let name = request.specifier().unwrap();
            if name.clone().eq("leaf".encode_utf16()) {
                return Ok(ModuleResolution::Module(ModuleKey(1)));
            }
            if name.eq("peer".encode_utf16()) {
                return Ok(ModuleResolution::Module(ModuleKey(2)));
            }
        }
        Ok(ModuleResolution::Denied)
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let name = String::from_utf16(request.specifier()).unwrap();
        if let Some(kind) = request.module_type() {
            assert_eq!(String::from_utf16(kind).unwrap(), "json");
            if name == "cached" {
                return Ok(ModuleResolution::Module(ModuleKey(0)));
            }
            assert_eq!(name, "typed");
            assert_eq!(request.referrer().source(), Some(include_str!("plain.mjs")));
            return Ok(ModuleResolution::Rejected(ErrorKind::Type));
        }
        Ok(match name.as_str() {
            "parked" => ModuleResolution::Module(ModuleKey(0)),
            "ready" => ModuleResolution::Module(ModuleKey(1)),
            "plain" => ModuleResolution::Module(ModuleKey(2)),
            "missing" => ModuleResolution::Rejected(ErrorKind::Syntax),
            _ => ModuleResolution::Denied,
        })
    }
}

struct Graph;

impl ModuleLoader for Graph {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    fn identity(&self, key: ModuleKey) -> Option<ModuleIdentity> {
        Some(ModuleIdentity(u64::from(key.0)))
    }

    async fn module_buffer(&self, slots: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(slots)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let name: Vec<_> = request.specifier().unwrap().collect();
        Ok(match String::from_utf16(&name).unwrap().as_str() {
            "leaf" => ModuleResolution::Module(ModuleKey(0)),
            "fail" => ModuleResolution::Module(ModuleKey(1)),
            "child" => ModuleResolution::Module(ModuleKey(2)),
            "parent" => ModuleResolution::Module(ModuleKey(3)),
            "idle" => ModuleResolution::Module(ModuleKey(4)),
            _ => ModuleResolution::Denied,
        })
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let name = request.specifier().iter().copied();
        if request.module_type().is_none() && name.eq("leaf".encode_utf16()) {
            Ok(ModuleResolution::Module(ModuleKey(0)))
        } else {
            Ok(ModuleResolution::Denied)
        }
    }
}

fn program(goal: Goal, source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions {
            goal,
            strict: false,
        },
        &Policy::permissive(),
    ))
    .unwrap()
}

/// Keep two imports waiting for the same evaluation. The other module
/// finishes behind two synchronous loads and ahead of a typed request.
///
/// # Panics
/// A different order of evaluation would capture the wrong queue.
pub fn record() -> (CapturedCheckpoint, Text) {
    let modules = [
        program(Goal::Module, include_str!("parked.mjs")),
        program(Goal::Module, include_str!("ready.mjs")),
        program(Goal::Module, include_str!("plain.mjs")),
    ];
    let realm = Realm::new(&Loader, &Policy::permissive());
    run(realm.execute(&program(Goal::Script, include_str!("setup.raw.js")))).unwrap();
    for loads in [3, 2] {
        for _ in 0..loads {
            assert!(run(realm.run_next_module_job(&modules, &Loader)).unwrap());
        }
        assert!(run(realm.run_next_job()).unwrap());
    }
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Only the final request needs a loader. None of the previously evaluated
/// modules should be requested or compiled again.
///
/// # Panics
/// Both frozen and re-saved realms must deliver each result exactly once.
pub fn restore(checkpoint: &Checkpoint, data: &[u8]) {
    for branch in migrated(checkpoint, data) {
        assert!(run(branch.run_next_module_job::<Vec<u8>, _>(&[], &Loader)).unwrap());
        for source in [
            include_str!("resume.js"),
            include_str!("cases/check_imports.js"),
        ] {
            while run(branch.run_next_job()).unwrap() {}
            assert_eq!(
                run(branch.execute(&program(Goal::Script, source))).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

fn migrated(checkpoint: &Checkpoint, data: &[u8]) -> [Realm<'static, Services>; 2] {
    migrated_with(&Loader, checkpoint, data)
}

fn migrated_with(
    host: &'static Services,
    checkpoint: &Checkpoint,
    data: &[u8],
) -> [Realm<'static, Services>; 2] {
    let policy = Policy::permissive();
    let mut input = Input::new(data);
    let realm = run(Realm::restore(host, &policy, checkpoint, &mut input)).unwrap();
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        checkpoint.budget().used(Resource::Fuel)
    );
    let copy = resave(host, &realm);
    [realm, copy]
}

fn resave(host: &'static Services, realm: &Realm<'_, Services>) -> Realm<'static, Services> {
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    assert_eq!(
        current.budget().used(Resource::Fuel),
        realm.used(Resource::Fuel).unwrap()
    );
    run(Realm::restore(
        host,
        &Policy::permissive(),
        &current,
        &mut out.input(),
    ))
    .unwrap()
}

/// A parent waiting on its child allocates its result before its body.
/// Freeze after that body starts, with a strict default parameter still live.
///
/// # Panics
/// Both awaits must park before the checkpoint.
pub fn waiting_record() -> (CapturedCheckpoint, Text) {
    let modules = [
        include_str!("waiting.mjs"),
        include_str!("cases/waiting_leaf.raw.js"),
    ]
    .map(|source| program(Goal::Module, source));
    let realm = Realm::new(&Loader, &Policy::permissive());
    let ValueHandle::Object(promise) =
        run(realm.execute_module_value(ModuleKey(0), &modules, &Loader)).unwrap()
    else {
        panic!("missing evaluation promise");
    };
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// A fresh loader must not be needed to finish either saved activation.
///
/// # Panics
/// The parameter must retain its post-child value across the await.
pub fn waiting_restore(checkpoint: &Checkpoint, data: &[u8]) {
    let resume = program(Goal::Script, include_str!("cases/waiting_release.js"));
    let done = program(Goal::Script, include_str!("cases/waiting_done.js"));
    for branch in migrated(checkpoint, data) {
        assert_eq!(run(branch.execute(&resume)).unwrap(), Value::Boolean(true));
        while run(branch.run_next_job()).unwrap() {}
        assert_eq!(run(branch.execute(&done)).unwrap(), Value::Boolean(true));
    }
}

fn failing_module() -> Program<Vec<u8>> {
    program(Goal::Module, include_str!("cases/history_failure.raw.js"))
}

/// A typed, local import can cache a thrown guest object. Leave its delivery
/// queued alongside a standalone module suspended at top-level await.
///
/// # Panics
/// The import must run before saving either module's metadata.
pub fn history_record() -> (CapturedCheckpoint, Text) {
    let realm = Realm::new(&Loader, &Policy::permissive());
    // Retain leaf first, then expose the two namespaces in the opposite order.
    let modules = [
        include_str!("cases/history_root.raw.js"),
        include_str!("cases/history_leaf.raw.js"),
        include_str!("cases/history_peer.raw.js"),
    ]
    .map(|source| program(Goal::Module, source));
    run(realm.execute_module(ModuleKey(0), &modules, &Loader)).unwrap();
    let setup = program(Goal::Script, include_str!("history.raw.js"));
    run(realm.execute(&setup)).unwrap();
    assert!(run(realm.run_next_module_job(&[failing_module()], &Loader)).unwrap());
    let standalone = program(
        Goal::Module,
        include_str!("cases/history_standalone.raw.js"),
    );
    run(realm.execute(&standalone)).unwrap();
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Resolve the same request again, without re-evaluating the failed module.
///
/// # Panics
/// Both deliveries must retain the exception and distinct import.meta objects.
pub fn history_restore(checkpoint: &Checkpoint, data: &[u8]) {
    let before = program(Goal::Script, include_str!("cases/history_before.js"));
    let after = program(Goal::Script, include_str!("history.resume.js"));
    for branch in migrated(checkpoint, data) {
        assert_eq!(run(branch.execute(&before)).unwrap(), Value::Boolean(true));
        while run(branch.run_next_job()).unwrap() {}
        run(branch.execute(&program(
            Goal::Script,
            include_str!("cases/history_again.js"),
        )))
        .unwrap();
        assert!(run(branch.run_next_module_job(&[failing_module()], &Loader)).unwrap());
        while run(branch.run_next_job()).unwrap() {}
        assert_eq!(run(branch.execute(&after)).unwrap(), Value::Boolean(true));
    }
}

/// Freeze a private static graph. Top-level await retains its edges even
/// though the loader assigns neither module a shared identity.
///
/// # Panics
/// The root must still be waiting for the leaf.
pub fn private_record() -> (CapturedCheckpoint, Text) {
    let modules = [
        include_str!("cases/private_root.raw.js"),
        include_str!("cases/private_leaf.raw.js"),
    ]
    .map(|source| program(Goal::Module, source));
    let realm = Realm::new(&Loader, &Policy::permissive());
    let ValueHandle::Object(promise) =
        run(realm.execute_module_value(ModuleKey(0), &modules, &Loader)).unwrap()
    else {
        panic!("missing evaluation promise");
    };
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// A private parent must resume once, with the live binding, without a loader.
///
/// # Panics
/// The saved and re-saved graphs must preserve evaluation order.
pub fn private_restore(checkpoint: &Checkpoint, data: &[u8]) {
    for branch in migrated(checkpoint, data) {
        let before = program(Goal::Script, include_str!("cases/private_before.js"));
        assert_eq!(run(branch.execute(&before)).unwrap(), Value::Boolean(true));
        while run(branch.run_next_job()).unwrap() {}
        let after = program(Goal::Script, include_str!("cases/private_after.js"));
        assert_eq!(run(branch.execute(&after)).unwrap(), Value::Boolean(true));
    }
}

fn settled_leaf() -> Program<Vec<u8>> {
    program(Goal::Module, include_str!("cases/settled_leaf.raw.js"))
}

/// The root needs an evaluation promise only because one dependency awaits.
/// The other dependency completes synchronously and has no promise to restore.
///
/// # Panics
/// The graph must finish before the script queues an untyped import.
pub fn settled_record() -> (CapturedCheckpoint, Text) {
    let realm = Realm::new(&Loader, &Policy::permissive());
    // Retain the request's script before the shared module identities.
    let setup = program(Goal::Script, include_str!("cases/settled_setup.raw.js"));
    run(realm.execute(&setup)).unwrap();
    let modules = [
        settled_leaf(),
        program(Goal::Module, include_str!("cases/settled_root.raw.js")),
        program(Goal::Module, include_str!("cases/settled_child.raw.js")),
    ];
    let ValueHandle::Object(promise) =
        run(realm.execute_module_value(ModuleKey(1), &modules, &Graph)).unwrap()
    else {
        panic!("missing evaluation promise");
    };
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(
        realm.promise_result(promise).unwrap(),
        Some(ValueHandle::Undefined)
    );
    run(realm.execute(&program(
        Goal::Script,
        include_str!("cases/settled_request.raw.js"),
    )))
    .unwrap();
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Grant the pending request access to the already evaluated leaf only.
///
/// # Panics
/// Delivery must update the saved namespace exactly once without rerunning the leaf.
pub fn settled_restore(checkpoint: &Checkpoint, data: &[u8]) {
    let modules = [settled_leaf()];
    let before = program(Goal::Script, include_str!("cases/settled_before.js"));
    let after = program(Goal::Script, include_str!("cases/settled_after.js"));
    for branch in migrated(checkpoint, data) {
        assert_eq!(run(branch.execute(&before)).unwrap(), Value::Boolean(true));
        assert!(run(branch.run_next_module_job(&modules, &Graph)).unwrap());
        while run(branch.run_next_job()).unwrap() {}
        assert_eq!(run(branch.execute(&after)).unwrap(), Value::Boolean(true));
    }
}

/// An abrupt first walk leaves a linked sibling and a cycle. Enter the cycle
/// from its other member to freeze a running child and a waiting parent.
///
/// # Panics
/// The initial throw must preserve identity and the second entry must suspend.
pub fn graph_record() -> (CapturedCheckpoint, Text) {
    let modules = [
        include_str!("cases/graph_root.raw.js"),
        include_str!("cases/graph_failure.raw.js"),
        include_str!("cases/graph_child.raw.js"),
        include_str!("cases/graph_parent.raw.js"),
        include_str!("cases/graph_idle.raw.js"),
    ]
    .map(|source| program(Goal::Module, source));
    let realm = Realm::new(&Loader, &Policy::permissive());
    let marker = run(realm.execute_value(&program(
        Goal::Script,
        include_str!("cases/graph_setup.raw.js"),
    )))
    .unwrap();
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &modules, &Graph)),
        Err(ModuleError::Execution(ExecutionError::Exception(v))) if v == marker
    ));
    let ValueHandle::Object(promise) =
        run(realm.execute_module_value(ModuleKey(3), &modules, &Graph)).unwrap()
    else {
        panic!("missing cycle promise");
    };
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// The cycle completes without a new loader or a replay of the failed walk.
///
/// # Panics
/// The child must finish first and the re-exported namespaces must form a cycle.
pub fn graph_restore(checkpoint: &Checkpoint, data: &[u8]) {
    for branch in migrated(checkpoint, data) {
        for source in [
            include_str!("cases/graph_before.js"),
            include_str!("cases/graph_after_child.js"),
        ] {
            assert_eq!(
                run(branch.execute(&program(Goal::Script, source))).unwrap(),
                Value::Boolean(true)
            );
            assert!(run(branch.run_next_job()).unwrap());
        }
        assert!(!run(branch.run_next_job()).unwrap());
        let settled = resave(&Loader, &branch);
        let probe = program(Goal::Script, include_str!("cases/graph_done.js"));
        assert_eq!(run(settled.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Park a host adapter twice: once with a caller below it and once after
/// replacing a strict tail caller defined in a different guest script.
///
/// # Panics
/// Both calls must suspend before either import runs.
pub fn adapter_record() -> (CapturedCheckpoint, Text) {
    let realm = Realm::new(&Adapter, &Policy::permissive());
    let api = program(Goal::Script, include_str!("adapter.raw.js"));
    run(realm.install_adapter(AdapterSource::new(&api).unwrap())).unwrap();
    // Resolve both awaits from a third script. Losing a replaced caller
    // must not be masked by a job that already carries the same identity.
    for script in [
        include_str!("cases/adapter_setup.raw.js"),
        TAIL,
        include_str!("cases/adapter_call_tail.raw.js"),
        SETTLE,
    ] {
        run(realm.execute(&program(Goal::Script, script))).unwrap();
    }
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Indirect eval in the adapter inherits either the job's script or the
/// caller that the adapter replaced. The adapter has no loader identity.
///
/// # Panics
/// Each request must retain its guest referrer and deliver one rejection.
pub fn adapter_restore(checkpoint: &Checkpoint, data: &[u8]) {
    for branch in migrated_with(&Adapter, checkpoint, data) {
        for _ in 0..2 {
            assert!(run(branch.run_next_job()).unwrap());
        }
        for script in [SETTLE, TAIL] {
            assert_eq!(
                branch
                    .pending_module(|request| request.referrer().source() == Some(script))
                    .unwrap(),
                Some(true)
            );
            assert!(run(branch.run_next_module_job::<Vec<u8>, _>(&[], &Adapter)).unwrap());
        }
        while run(branch.run_next_job()).unwrap() {}
        let probe = program(Goal::Script, include_str!("cases/adapter_done.js"));
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}
