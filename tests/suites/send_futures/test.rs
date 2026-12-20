//! The public trait bounds must suffice to move each interpreter future.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::Future;

use jillclimb::{
    Budget, Checkpoint, CompileOptions, ExtensionId, Goal, GrammarAccess, HostBinding, LowerAccess,
    ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, ParseHost, Policy,
    Pristine, Program, Realm, Resource, Runtime, SnapshotReader, Timeout, Value, ValueHandle,
    compile, parse,
};
use jillclimb_host::Local;
use jillclimb_snapshot_examples::{Encoding, Output};

struct Loader;

impl ModuleLoader for Loader {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        assert_eq!(referrer, ModuleKey(0));
        assert_eq!(request.attributes(), 0);
        assert!(request.specifier().unwrap().eq("counter".encode_utf16()));
        Ok(ModuleResolution::Module(ModuleKey(1)))
    }
}

// All call sites are generic. The Send assertion applies to the original
// future before it is polled, even if the concrete test host never suspends.
fn run<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    jillclimb_host::run(future)
}

fn program<H>(host: &H, policy: &Policy, goal: Goal, source: &str) -> Program<H::BytecodeBuffer>
where
    H: ParseHost + LowerAccess<CodeError = <H as GrammarAccess>::GrammarError>,
{
    let options = CompileOptions {
        goal,
        ..CompileOptions::default()
    };
    let tree = run(parse(host, source, options, policy)).unwrap();
    assert!(!tree.nodes().unwrap().is_empty());
    run(compile(host, source, options, policy)).unwrap()
}

fn restore<'h, H, R>(
    host: &'h H,
    policy: &Policy,
    checkpoint: &Checkpoint,
    input: &mut R,
) -> Realm<'h, H>
where
    H: Runtime + jillclimb::ImportHost,
    R: SnapshotReader,
{
    run(Realm::restore(host, policy, checkpoint, input)).unwrap()
}

fn observe<H, B>(realm: &Realm<'_, H>, script: &Program<B>) -> Value
where
    H: Runtime,
    B: AsRef<[u8]> + Sync,
{
    let Some(id) = run(realm.execute_object(script)).unwrap() else {
        panic!("expected a function");
    };
    run(realm.call(id, ValueHandle::Undefined, &[]))
        .unwrap()
        .raw()
}

fn evaluate<H, L>(host: &H, loader: &L)
where
    H: Runtime + jillclimb::ImportHost,
    L: ModuleLoader<Error = H::Error>,
{
    let policy = Policy::default();
    let template = run(Pristine::new(host, &policy)).unwrap();
    let realm = Realm::from_template(host, &policy, &template);
    run(realm.install(None, "alias", HostBinding::Global)).unwrap();
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(1),
    };
    run(realm.install_constructor(None, "Widget", binding, 0)).unwrap();
    let sources = [
        include_str!("cases/evaluate.js"),
        include_str!("cases/evaluate_2.js"),
    ];
    let modules = sources.map(|source| program(host, &policy, Goal::Module, source));
    run(realm.execute_module(ModuleKey(0), &modules, loader)).unwrap();
    let script = program(
        host,
        &policy,
        Goal::Script,
        include_str!("cases/read_read.js"),
    );
    assert_eq!(observe(&realm, &script), Value::Number(41.0));
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let restored = restore(host, &policy, &checkpoint, &mut output.input());
    // A module loader cannot consume an ordinary promise reaction.
    assert!(!run(restored.run_next_module_job(&modules, loader)).unwrap());
    assert!(run(restored.run_next_job()).unwrap());
    assert!(!run(restored.run_next_job()).unwrap());
    assert_eq!(run(restored.poll_timeout()).unwrap(), Timeout::Idle);
    assert_eq!(
        run(restored.parse_json(b"42")).unwrap(),
        ValueHandle::Number(42.0)
    );
    let mut budget = Budget::new(&policy);
    let copy = run(script.duplicate(host, &mut budget)).unwrap();
    assert_eq!(copy.budget().used(Resource::MemoryBytes), script.byte_len());
    assert_eq!(observe(&restored, copy.program()), Value::Number(42.0));
    drop(copy);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(observe(&realm, &script), Value::Number(41.0));
}

/// Generic clients can move compile, execution, module, job and restore
/// futures. Only the scheduled realm sees the job update its imported binding.
#[test]
fn queued_module_update_stays_isolated_after_restore() {
    evaluate(&Local, &Loader);
}
