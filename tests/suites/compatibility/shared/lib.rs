//! Host-supplied bytecode and grants for storage, secondary realms and shared blocks.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use climb_buffer_bytes::{Publication, publication, transfer};
use climb_mirror::{memory_id, retire};
use jillclimb::bytecode::{Instruction, Target};
use jillclimb::{
    CacheReader, CacheRecord, CapturedCheckpoint, Checkpoint, CompileOptions, ExtensionHost,
    ExtensionId, Fault, Host, HostBinding, HostDispatch, HostFunctionKey, HostResult, Immediate,
    Limit, MemoryId, MirrorTransfer, NativeResult, Policy, Program, ProgramSlot, PumpError, Realm,
    RealmSetup, Request, Resource, SecondaryRealmHost, SharedBlocks, SharedEscrow, SharedId,
    SharedMemory, SharedToken, SnapshotError, Timeout, Value, WaitQueue, compile, export_cache,
    import_cache,
};
use jillclimb_fixture_text::{Input, Text};
use jillclimb_host::{ChildGrant, Local, ManualClock, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (ProgramBuffer, program_buffer, $element:ty) => {
        type ProgramBuffer = Vec<$element>;

        async fn program_buffer(&self, slots: usize) -> Result<Self::ProgramBuffer, Self::Error> {
            self.capacity.store(slots, Relaxed);
            jillclimb_host::storage(slots)
        }
    };
    (BufferBytes, buffer_bytes, $element:ty) => {
        jillclimb_host::implement_storage!(BufferBytes, buffer_bytes, $element);

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            self.block.as_ref().filter(|_| key == KEY)
        }

        fn escrow_shared(&self, key: SharedId) -> Result<Option<SharedEscrow<'_>>, Self::Error> {
            Ok(self
                .shared_memory(key)
                .map(|block| SharedEscrow::new(block, TOKEN)))
        }

        fn authorize_shared(&self, token: SharedToken) -> Result<Option<SharedId>, Self::Error> {
            Ok((self.block.is_some() && token == TOKEN).then_some(KEY))
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const ALIAS: ExtensionId = ExtensionId::new(1);
const CHILD: ExtensionId = ExtensionId::new(2);
const PROTECT: ExtensionId = ExtensionId::new(3);
const PROTECT_KEY: HostFunctionKey = HostFunctionKey(u64::MAX);
const INITIALIZE: ExtensionId = ExtensionId::new(4);
const PUBLISH: ExtensionId = ExtensionId::new(5);
const FACTORY_KEY: HostFunctionKey = HostFunctionKey(20);
const FACTORY: ExtensionId = ExtensionId::new(6);
const RESUMED: ExtensionId = ExtensionId::new(7);
const EXTEND: ExtensionId = ExtensionId::new(8);
const RETIRE: ExtensionId = ExtensionId::new(9);
const SAME_VIEW: ExtensionId = ExtensionId::new(10);
const PRIVATE: MemoryId = memory_id(0).unwrap();
const GET_CONTEXT: u32 = u32::MAX;
const GET_TARGET: u32 = 0;
const OWNERS: [MemoryId; 2] = [memory_id(7).unwrap(), memory_id(11).unwrap()];
static BLOCKS: SharedBlocks = SharedBlocks::new();
static SETUP: RealmSetup = RealmSetup::new(None, &[]);
const KEY: SharedId = SharedId::new(0);
const TOKEN: SharedToken = SharedToken::new(u64::MAX);

#[derive(Default)]
struct Services<'a> {
    block: Option<SharedMemory<'a>>,
    clock: ManualClock,
    scripts: bool,
    extra: AtomicUsize,
    capacity: AtomicUsize,
}

impl jillclimb::ClockHost<TryReserveError> for Services<'_> {
    type Clock = ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

impl Host for Services<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }

    async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        assert_eq!(request.resource(), Resource::MemoryBytes);
        // Don't spend the table grant on small requests for temporary registers.
        if request.minimum().get() < size_of::<ProgramSlot<Vec<u8>>>() {
            return Ok(request.minimum());
        }
        Ok(request
            .minimum()
            .checked_add(self.extra.swap(0, Relaxed))
            .unwrap())
    }
}

impl SecondaryRealmHost for Services<'_> {
    type Realms = ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        ChildGrant::select(true)
    }
}

impl jillclimb::StringCompilationHost for Services<'_> {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.scripts)
    }
}

impl ExtensionHost for Services<'_> {
    const OWNERS: Option<&'static jillclimb::ExtensionOwners> = {
        static REGISTRY: jillclimb::ExtensionOwners = jillclimb::ExtensionOwners::new();
        Some(&REGISTRY)
    };

    fn native_service(&self, id: ExtensionId) -> bool {
        id == FACTORY || id == RESUMED || id == SAME_VIEW
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (_, service, mut call) = request.into_parts();
        if service == FACTORY {
            let mut call = call.native().unwrap();
            assert_eq!(call.method_id(), None);
            let [Value::Object(context), Value::Boolean(constructor)] = *call.arguments() else {
                panic!("expected a context and constructor flag")
            };
            let method = if constructor { GET_TARGET } else { GET_CONTEXT };
            let id = call
                .method("native", 0, context, method, constructor)
                .await
                .unwrap();
            return Ok(Some(call.finish(NativeResult::Return(Value::Object(id)))));
        }
        if service == RESUMED {
            let call = call.native().unwrap();
            let context = call.context().unwrap();
            let id = match call.method_id().unwrap() {
                GET_CONTEXT => {
                    assert_eq!(call.new_target(), None);
                    context
                }
                GET_TARGET => call.new_target().unwrap_or(context),
                _ => panic!("unexpected method"),
            };
            return Ok(Some(call.finish(NativeResult::Return(Value::Object(id)))));
        }
        if service == CHILD {
            return Ok(Some(HostResult::CreateRealm(&SETUP)));
        }
        if service == PROTECT {
            transfer(
                call.bound_mirror(0, false, 4).unwrap(),
                PRIVATE,
                MirrorTransfer::Initialize(&[42, 0, 0, 0]),
            )
            .unwrap();
            return Ok(Some(HostResult::Return(Immediate::Undefined)));
        }
        if service == INITIALIZE {
            for (index, memory) in OWNERS.into_iter().enumerate() {
                transfer(
                    call.bound_mirror(index, true, 4).unwrap(),
                    memory,
                    MirrorTransfer::Initialize(&[1, 2, 3, 4]),
                )
                .unwrap();
            }
            return Ok(Some(HostResult::Return(Immediate::Undefined)));
        }
        if service == PUBLISH {
            let clean = call.bound_mirror(0, true, 4).unwrap();
            let Some(Publication::Clean(ack)) = publication(clean, OWNERS[0]) else {
                panic!("unexpected write to the clean buffer")
            };
            ack.confirm(&[1, 2, 3, 4]).unwrap();

            // A different memory cannot consume the pending guest write.
            let dirty = call.bound_mirror(1, true, 4).unwrap();
            assert!(publication(dirty, OWNERS[0]).is_none());
            let dirty = call.bound_mirror(1, true, 4).unwrap();
            let mut bytes = [0; 4];
            match publication(dirty, OWNERS[1]).unwrap() {
                Publication::Clean(ack) => ack.confirm(&[1, 2, 3, 42]).unwrap(),
                Publication::Dirty(write) => write.copy_to(&mut bytes).unwrap(),
            }
            return Ok(Some(HostResult::Return(Immediate::Number(f64::from(
                bytes[3],
            )))));
        }
        if service == SAME_VIEW {
            let view = call.mirror_id(0).unwrap();
            let mut native = call.native().unwrap();
            let absent = native.arguments().len();
            assert!(matches!(native.mirror_id(absent), Err(Fault::InvalidState)));
            let same = Value::Boolean(native.mirror_id(0).unwrap() == view);
            return Ok(Some(native.finish(NativeResult::Return(same))));
        }
        if service == EXTEND {
            return Ok(Some(call.alias_mirror(Some(0), 1, OWNERS[0])));
        }
        if service == RETIRE {
            let view = call.mirror_id(0).unwrap();
            let result = retire(PRIVATE, view, |permission| call.detach_bound(0, permission));
            return Ok(Some(result.unwrap()));
        }
        assert_eq!(service, ALIAS);
        let previous = (call.arguments().len() == 2).then_some(1);
        Ok(Some(call.alias_local_shared(previous, 0)))
    }
}

jillclimb_host::implement_storage!(Services<'_> => storage; clock, realms, scripts);

struct Reordered<R> {
    original: R,
    instructions: std::vec::IntoIter<Instruction>,
}

impl<R: CacheReader> CacheReader for Reordered<R> {
    type Error = R::Error;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        match self.original.next_record()? {
            Some(CacheRecord::Instruction(_)) => Ok(Some(CacheRecord::Instruction(
                self.instructions.next().unwrap(),
            ))),
            record => Ok(record),
        }
    }
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::permissive(),
    ))
    .unwrap()
}

/// # Panics
/// The guest must keep a reference after deleting the original property.
pub fn record_function_key() -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    let realm = Realm::new(&host, &Policy::permissive());
    run(realm.install(
        None,
        "protect",
        HostBinding::KeyedFunction {
            arity: 1,
            service: PROTECT,
            key: PROTECT_KEY,
        },
    ))
    .unwrap();
    let setup = script(include_str!("cases/function_key.js"));
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// # Panics
/// An authorized key must grant the saved alias access to the service.
pub fn restore_function_key(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let realm = run(Realm::restore_with_functions(
        &host,
        &Policy::permissive(),
        checkpoint,
        &mut Input::new(data),
        |key| Ok((key == PROTECT_KEY).then_some(PROTECT)),
    ))
    .unwrap();
    let probe = script(include_str!("cases/function_key_resume.js"));
    assert_eq!(run(realm.execute(&probe)).unwrap(), Value::Boolean(true));
}

/// # Panics
/// Method aliases must outlive the global property that created them.
pub fn record_host_methods() -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    let realm = Realm::new(&host, &Policy::permissive());
    for (binding, setup) in [
        (
            HostBinding::Function {
                arity: 2,
                service: FACTORY,
            },
            include_str!("cases/unkeyed_method.js"),
        ),
        (
            HostBinding::KeyedFunction {
                arity: 2,
                service: FACTORY,
                key: FACTORY_KEY,
            },
            include_str!("cases/host_methods.js"),
        ),
    ] {
        run(realm.install(None, "factory", binding)).unwrap();
        assert_eq!(
            run(realm.execute(&script(setup))).unwrap(),
            Value::Boolean(true)
        );
    }
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// # Panics
/// A single grant must authorize the original aliases and leave methods
/// created through an unkeyed function unbound.
pub fn restore_host_methods(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let mut grants = 0;
    let realm = run(Realm::restore_with_functions(
        &host,
        &Policy::permissive(),
        checkpoint,
        &mut Input::new(data),
        |key| {
            assert_eq!(key, FACTORY_KEY);
            grants += 1;
            Ok(Some(RESUMED))
        },
    ))
    .unwrap();
    assert_eq!(grants, 1);
    let probe = script(include_str!("cases/host_methods_resume.js"));
    assert_eq!(run(realm.execute(&probe)).unwrap(), Value::Boolean(true));
    let unkeyed = script(include_str!("cases/unkeyed_method_resume.js"));
    assert!(matches!(
        run(realm.execute(&unkeyed)),
        Err(jillclimb::ExecutionError::Fault(Fault::MissingCapability(
            jillclimb::Capability::Extension
        )))
    ));
}

/// Freeze a protected local buffer and a shared wait beyond the clock's range.
///
/// # Panics
/// The trusted host must be able to install the key during setup.
pub fn record_protected() -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    host.clock.set(0);
    let realm = Realm::new(&host, &Policy::permissive());
    run(realm.install(
        None,
        "protect",
        HostBinding::Function {
            arity: 1,
            service: PROTECT,
        },
    ))
    .unwrap();
    assert_eq!(
        run(realm.execute(&script(include_str!("protected.raw.js")))).unwrap(),
        Value::Boolean(true)
    );
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Only a migrated realm can have a detach key without a memory owner.
///
/// # Panics
/// The older host's checkpoint must survive a save without running any code.
pub fn resave_protected(checkpoint: &Checkpoint, data: &[u8]) -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    host.clock.set(0);
    let realm = run(Realm::restore(
        &host,
        &Policy::permissive(),
        checkpoint,
        &mut Input::new(data),
    ))
    .unwrap();
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Both restores preserve the detach key and the pending finite timeout.
///
/// # Panics
/// A transfer must fail without detaching the original view.
pub fn restore_protected(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    host.clock.set(0);
    let probe = script(include_str!("protected.resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        assert_eq!(
            run(branch.poll_timeout()).unwrap(),
            Timeout::PendingAt(i64::MAX)
        );
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
        assert_eq!(run(branch.poll_timeout()).unwrap(), Timeout::Idle);
        while run(branch.run_next_job()).unwrap() {}
        assert_eq!(
            run(branch.execute(&script(include_str!("cases/check_wake.js")))).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Freeze fixed shared mirrors with and without an unpublished guest write.
///
/// # Panics
/// Each local shared block must accept its native owner and initial bytes.
pub fn record_mirrors() -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    let realm = Realm::new(&host, &Policy::permissive());
    for (name, arity, service) in [("alias", 1, ALIAS), ("initialize", 2, INITIALIZE)] {
        run(realm.install(None, name, HostBinding::Function { arity, service })).unwrap();
    }
    assert_eq!(
        run(realm.execute(&script(include_str!("mirrors.raw.js")))).unwrap(),
        Value::Boolean(true)
    );
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Only the owner of the dirty mirror can publish its pending write.
///
/// # Panics
/// Both restores must retain the two owners and distinguish clean and dirty bytes.
pub fn restore_mirrors(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let probe = script(include_str!("mirrors.resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        run(branch.install(
            None,
            "publish",
            HostBinding::Function {
                arity: 2,
                service: PUBLISH,
            },
        ))
        .unwrap();
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Compare a restored memory owner's grants with those of the live realm.
///
/// # Panics
/// Fails if either realm loses its shared prefix or refuses private retirement.
pub fn check_mirror_grants() {
    let host = Services::default();
    let policy = Policy::permissive();
    let live = Realm::new(&host, &policy);
    for (name, arity, service) in [
        ("alias", 1, ALIAS),
        ("initialize", 2, INITIALIZE),
        ("protect", 1, PROTECT),
    ] {
        run(live.install(None, name, HostBinding::Function { arity, service })).unwrap();
    }
    for setup in [
        include_str!("mirrors.raw.js"),
        include_str!("cases/pair_private.js"),
    ] {
        assert_eq!(
            run(live.execute(&script(setup))).unwrap(),
            Value::Boolean(true)
        );
    }

    let mut out = Output::new(Encoding::Fixed);
    let saved = live.snapshot(&mut out).unwrap();
    let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
    let probe = script(include_str!("cases/mirror_grants.js"));
    // Grant the host operations afresh in both branches.
    for (state, realm) in [("live", live), ("restored", restored)] {
        for (name, arity, service) in [
            ("extend", 2, EXTEND),
            ("sameView", 1, SAME_VIEW),
            ("retire", 1, RETIRE),
        ] {
            run(realm.install(None, name, HostBinding::Function { arity, service })).unwrap();
        }
        let result = run(realm.execute(&probe));
        assert!(
            matches!(result, Ok(Value::Boolean(true))),
            "{state} {result:?}"
        );
    }
}

/// Save mapped parameters whose cell IDs run opposite to their scope order.
///
/// # Panics
/// The adjusted prologue must verify and preserve the setup's guest result.
pub fn record_parameters() -> (CapturedCheckpoint, Text) {
    let source = include_str!("parameters.raw.js");
    let original = script(source);
    let mut instructions: Vec<_> = (0..original.layout().instructions)
        .map(|pc| original.instruction(Target(pc)).unwrap())
        .collect();
    // The compiler maps simple parameters before running any guest code.
    // Verified bytecode may call inner after binding outer's x but before
    // mapping it. Move the first statement ahead of Arguments and EnterBody
    // so inner allocates its cell first, without touching the saved snapshot.
    let outer = instructions
        .iter()
        .rposition(|op| matches!(op, Instruction::Arguments { mapped: true, .. }))
        .unwrap();
    let prologue = &mut instructions[outer..];
    let call = prologue
        .iter()
        .position(|op| matches!(op, Instruction::Call { .. }))
        .unwrap();
    let enter = prologue[..call]
        .iter()
        .position(|op| matches!(op, Instruction::EnterBody { .. }))
        .unwrap();
    prologue[..=call].rotate_left(enter + 1);
    record_adjusted(source, &original, instructions)
}

/// Park a generator with two `ResolveName` producers sharing one constant ID.
///
/// # Panics
/// Both writes must target the same register pair, verify and run.
pub fn record_reused_name() -> (CapturedCheckpoint, Text) {
    let source = include_str!("reused_name.raw.js");
    let original = script(source);
    let mut instructions: Vec<_> = (0..original.layout().instructions)
        .map(|pc| original.instruction(Target(pc)).unwrap())
        .collect();
    // The compiler emits a fresh constant for each spelling. A cache
    // producer can instead intern identical names before verification.
    let mut references = instructions.iter_mut().filter_map(|op| {
        if let Instruction::ResolveName { dst, name } = op {
            Some((dst, name))
        } else {
            None
        }
    });
    let (first, name) = references.next().unwrap();
    let (second, reused) = references.next().unwrap();
    assert_eq!(first, second);
    assert!(references.next().is_none());
    *reused = *name;
    record_adjusted(source, &original, instructions)
}

fn record_adjusted(
    source: &str,
    original: &Program<Vec<u8>>,
    instructions: Vec<Instruction>,
) -> (CapturedCheckpoint, Text) {
    let policy = Policy::permissive();
    let mut cache = Reordered {
        original: export_cache(original),
        instructions: instructions.into_iter(),
    };
    let program = run(import_cache(
        &Local,
        source,
        original.options(),
        &policy,
        &mut cache,
    ))
    .unwrap();
    let host = Services::default();
    let realm = Realm::new(&host, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Alias both closures to their own arguments object after each restore.
///
/// # Panics
/// Neither alias may be detached or crossed with the other invocation.
pub fn restore_parameters(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let probe = script(include_str!("parameters.resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Resume the assignment held in the reused reference pair.
///
/// # Panics
/// The original and re-saved generators must both complete the write once.
pub fn restore_reused_name(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let probe = script(include_str!("reused_name.resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Freeze the indexed representation of a table with colliding magnitudes.
///
/// # Panics
/// The setup must preserve all three colliding values.
pub fn record_magnitudes() -> (CapturedCheckpoint, Text) {
    magnitudes(&Policy::permissive())
}

/// Exact memory refills leave room for the live limbs but no spare buckets.
///
/// # Panics
/// The same setup must succeed even when the writer cannot retain an index.
pub fn record_compact() -> (CapturedCheckpoint, Text) {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    magnitudes(&policy)
}

fn magnitudes(policy: &Policy) -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    let realm = Realm::new(&host, policy);
    assert_eq!(
        run(realm.execute(&script(include_str!("magnitudes.raw.js")))).unwrap(),
        Value::Boolean(true)
    );
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Compact and indexed restores must agree on signed values and future lookups.
///
/// # Panics
/// Both the original and re-saved realm must pass the same probe.
pub fn restore_compact(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let probe = script(include_str!("magnitudes.resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// A constrained writer can keep an odd number of program slots with one spare.
///
/// # Panics
/// The host must see the exact-fit table and the smaller replacement.
pub fn record_growth() -> (CapturedCheckpoint, Text) {
    let host = Services::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let realm = Realm::new(&host, &policy);
    for source in [
        include_str!("cases/growth_a.raw.js"),
        include_str!("cases/growth_b.raw.js"),
        include_str!("cases/growth_c.raw.js"),
    ] {
        run(realm.execute(&script(source))).unwrap();
    }
    assert_eq!(host.capacity.load(Relaxed), 3);
    // Grant room for five slots with the fourth program's image. Six
    // would exceed peak memory while the three old slots are still live.
    host.extra
        .store(5 * size_of::<ProgramSlot<Vec<u8>>>(), Relaxed);
    run(realm.execute(&script(include_str!("cases/growth_d.raw.js")))).unwrap();
    assert_eq!(host.capacity.load(Relaxed), 5);
    let mut out = Text::default();
    // The tight execution grant leaves no headroom for tracing.
    let checkpoint = run(realm.wait_snapshot(&mut out)).unwrap();
    (checkpoint, out)
}

/// The spare slot and all four code identities survive both decoders.
///
/// # Panics
/// The fifth closure must not force another table allocation.
pub fn restore_growth(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    let probe = script(include_str!("cases/growth_resume.js"));
    for branch in migrated(&host, checkpoint, data) {
        assert_eq!(run(branch.execute(&probe)).unwrap(), Value::Boolean(true));
        assert_eq!(host.capacity.load(Relaxed), 5);
    }
}

/// Freeze closures from the same source with distinct globals and environments.
///
/// # Panics
/// Both child realms must finish setup before the checkpoint.
pub fn record_children() -> (CapturedCheckpoint, Text) {
    let host = Services {
        scripts: true,
        ..Services::default()
    };
    let realm = Realm::new(&host, &Policy::permissive());
    run(realm.install(
        None,
        "child",
        HostBinding::Function {
            arity: 0,
            service: CHILD,
        },
    ))
    .unwrap();
    run(realm.execute(&script(include_str!("children.raw.js")))).unwrap();
    while run(realm.run_next_job()).unwrap() {}
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// The saved closures must work even after the host withdraws string compilation.
///
/// # Panics
/// Rebinding a closure to its caller or restarting the generator fails the probe.
pub fn restore_children(checkpoint: &Checkpoint, data: &[u8]) {
    let host = Services::default();
    for branch in migrated(&host, checkpoint, data) {
        for source in [
            include_str!("children.resume.js"),
            include_str!("cases/check_children.js"),
        ] {
            assert_eq!(
                run(branch.execute(&script(source))).unwrap(),
                Value::Boolean(true)
            );
            while run(branch.run_next_job()).unwrap() {}
        }
    }
}

/// Freeze aliases, a pending local wait and a reaction from a second realm.
///
/// # Panics
/// A host setup or snapshot failure invalidates the fixture.
pub fn record() -> (CapturedCheckpoint, Text) {
    let mut words = [const { AtomicU64::new(0) }; 2];
    let queue = WaitQueue::new(&mut []);
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, Some(16))
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Services {
        block: Some(block),
        ..Services::default()
    };
    freeze(&host, include_str!("shared.raw.js"), false)
}

/// Freeze a timed local wait and a fixed host block without a wait queue.
///
/// # Panics
/// The host must provide the clock and both kinds of shared buffers.
pub fn record_aliases() -> (CapturedCheckpoint, Text) {
    let mut words = [AtomicU64::new(0)];
    let host = Services {
        block: Some(SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap()),
        ..Services::default()
    };
    host.clock.set(-2);
    freeze(&host, include_str!("aliases.raw.js"), true)
}

fn freeze(host: &Services<'_>, source: &str, legacy: bool) -> (CapturedCheckpoint, Text) {
    let realm = Realm::new(host, &Policy::permissive());
    for (name, arity, service) in [("alias", 2, ALIAS), ("child", 0, CHILD)] {
        run(realm.install(None, name, HostBinding::Function { arity, service })).unwrap();
    }
    if legacy {
        run(realm.install(
            None,
            "legacy",
            HostBinding::HtmlDda {
                service: ExtensionId::new(3),
            },
        ))
        .unwrap();
    }
    let buffer = run(realm.execute_object(&script(source))).unwrap().unwrap();
    run(realm.bind_shared(buffer, KEY)).unwrap();
    let mut out = Text::default();
    let checkpoint = realm.snapshot(&mut out).unwrap();
    (checkpoint, out)
}

/// Restore with permission for secondary realms but no shared block grant.
///
/// # Panics
/// Only use for fixtures the reader must refuse.
pub fn restore_error(
    checkpoint: &Checkpoint,
    data: &[u8],
) -> SnapshotError<TryReserveError, std::io::Error> {
    run(Realm::restore(
        &Services::default(),
        &Policy::permissive(),
        checkpoint,
        &mut Input::new(data),
    ))
    .err()
    .expect("unexpected successful restore")
}

/// Load the original stream without compiling probes, running jobs or saving.
///
/// # Panics
/// Every supported realm must restore with its original host grants.
pub fn restore_only(name: &str, checkpoint: &Checkpoint, data: &[u8]) {
    let mut words = [const { AtomicU64::new(0) }; 2];
    let queue = WaitQueue::new(&mut []);
    let block = match name {
        "shared" => Some(grown_block(&mut words, &queue)),
        "aliases" => Some(fixed_block(&mut words[..1])),
        _ => None,
    };
    let host = Services {
        block,
        ..Services::default()
    };
    let policy = Policy::permissive();
    let mut input = Input::new(data);
    let realm = if matches!(name, "" | "function_key" | "host_methods" | "children") {
        run(Realm::restore_with_functions(
            &host,
            &policy,
            checkpoint,
            &mut input,
            |key| Ok((key == PROTECT_KEY).then_some(PROTECT)),
        ))
    } else {
        run(Realm::restore(&host, &policy, checkpoint, &mut input))
    }
    .unwrap();
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        checkpoint.budget().used(Resource::Fuel)
    );
}

fn grown_block<'a>(words: &'a mut [AtomicU64], queue: &'a WaitQueue<'a>) -> SharedMemory<'a> {
    // A peer wrote the block and grew it after the checkpoint.
    SharedMemory::from_bytes(&BLOCKS, words, &[42; 12], Some(16))
        .unwrap()
        .with_waiters(queue)
        .unwrap()
}

fn fixed_block(words: &mut [AtomicU64]) -> SharedMemory<'_> {
    SharedMemory::from_bytes(&BLOCKS, words, &[17; 8], None).unwrap()
}

/// With a fresh grant, old wrappers must keep their lengths and see
/// writes to the same prefix.
///
/// # Panics
/// The frozen realm must restore and resume with the expected guest state.
pub fn restore(checkpoint: &Checkpoint, data: &[u8]) {
    let mut words = [const { AtomicU64::new(0) }; 2];
    let queue = WaitQueue::new(&mut []);
    let block = grown_block(&mut words, &queue);
    let host = Services {
        block: Some(block),
        ..Services::default()
    };
    for branch in migrated(&host, checkpoint, data) {
        while run(branch.run_next_job()).unwrap() {}
        for source in [
            include_str!("shared.resume.js"),
            include_str!("cases/check_wake.js"),
        ] {
            assert_eq!(
                run(branch.execute(&script(source))).unwrap(),
                Value::Boolean(true)
            );
            while run(branch.run_next_job()).unwrap() {}
        }
    }
}

/// The absolute deadline crosses the epoch. A fresh clock must neither
/// restart it nor fire the saved reaction twice.
///
/// # Panics
/// Both migrated copies must preserve the deadline and identity checks.
pub fn restore_aliases(checkpoint: &Checkpoint, data: &[u8]) {
    let mut words = [AtomicU64::new(0)];
    let host = Services {
        block: Some(fixed_block(&mut words)),
        ..Services::default()
    };
    for branch in migrated(&host, checkpoint, data) {
        host.clock.set(0);
        assert_eq!(run(branch.poll_timeout()).unwrap(), Timeout::PendingAt(1));
        host.clock.set(1);
        assert_eq!(run(branch.poll_timeout()).unwrap(), Timeout::Fired);
        assert_eq!(run(branch.poll_timeout()).unwrap(), Timeout::Idle);
        while run(branch.run_next_job()).unwrap() {}
        assert_eq!(
            run(branch.execute(&script(include_str!("aliases.resume.js")))).unwrap(),
            Value::Boolean(true)
        );
    }
}

fn migrated<'a>(
    host: &'a Services<'a>,
    checkpoint: &Checkpoint,
    data: &[u8],
) -> [Realm<'a, Services<'a>>; 2] {
    let policy = Policy::permissive();
    let mut input = Input::new(data);
    let realm = run(Realm::restore(host, &policy, checkpoint, &mut input)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    assert_eq!(
        current.budget().used(Resource::Fuel),
        checkpoint.budget().used(Resource::Fuel)
    );
    let copy = run(Realm::restore(host, &policy, &current, &mut out.input())).unwrap();
    [realm, copy]
}
