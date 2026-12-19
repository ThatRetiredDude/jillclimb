#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    Builder, CompileOptions, Constant, ConstantId, Goal, ImageHost, Instruction, Layout, Program,
    Register, Text, VerificationHost,
};
use jillclimb_call::ErrorKind;
use jillclimb_environment::{
    BindingKind, EnvironmentAccess, EnvironmentHost, EnvironmentId, EnvironmentSlot, Environments,
};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_lexical::{Access, Bindings, intern_name, intern_text};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, OwnedBudget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

const READY: Local = Local::Ready;

enum Local {
    Ready,
    RefuseSlots,
    ShortUnits,
    PendingUnits,
}

struct Children(bool);

impl jillclimb_realm_permission::SecondaryRealmPermission for Children {
    fn granted(&self) -> bool {
        self.0
    }
}

impl jillclimb_realm_permission::SecondaryRealmHost for Local {
    type Realms = Children;

    fn secondary_realms(&self) -> &Self::Realms {
        if matches!(self, Self::Ready) {
            &Children(true)
        } else {
            &Children(false)
        }
    }
}

impl Host for Local {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_bytecode::PatternHost for Local {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).map_err(|_| fmt::Error)?;
        rows.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(rows)
    }
}

impl ImageHost for Local {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Self::Error> {
        Ok(vec![0; bytes])
    }
}

impl VerificationHost for Local {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).map_err(|_| fmt::Error)?;
        rows.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(rows)
    }
}

impl HeapHost for Local {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, slots: usize) -> Result<Self::HeapSlots, Self::Error> {
        if matches!(self, Self::RefuseSlots) {
            return Err(fmt::Error);
        }
        Ok(vec![HeapSlot::default(); slots])
    }
    async fn string_units(&self, units: usize) -> Result<Self::StringUnits, Self::Error> {
        match self {
            Self::ShortUnits => Ok(Vec::new()),
            Self::PendingUnits => pending().await,
            Self::Ready | Self::RefuseSlots => Ok(vec![0; units]),
        }
    }
}

impl EnvironmentAccess for Local {
    type EnvironmentError = <Self as Host>::Error;
    type EnvironmentStorage = Self;

    fn environment_provider(&self) -> &Self::EnvironmentStorage {
        self
    }
}

impl EnvironmentHost for Local {
    type Error = <Self as Host>::Error;
    type EnvironmentBuffer = Vec<EnvironmentSlot>;
    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        Ok(vec![EnvironmentSlot::default(); slots])
    }
}

struct Signal(AtomicBool);

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

fn run<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

fn program(
    goal: Goal,
    units: &[u16],
    constants: &[Constant],
    instructions: &[Instruction],
) -> Program<Vec<u8>> {
    let layout = Layout {
        registers: 1,
        constants: u32::try_from(constants.len()).unwrap(),
        instructions: u32::try_from(instructions.len() + 1).unwrap(),
    };
    let mut budget = Budget::new(&Policy::default());
    let (mut code, mut memory) = run(Builder::with_text(
        &READY,
        &mut budget,
        "",
        CompileOptions {
            goal,
            strict: false,
        },
        layout,
        units.len().try_into().unwrap(),
    ))
    .unwrap();
    for unit in units {
        code.unit(*unit).unwrap();
    }
    for constant in constants {
        code.constant(*constant).unwrap();
    }
    for instruction in instructions {
        code.emit(*instruction).unwrap();
    }
    code.emit(Instruction::Return { src: Register(0) }).unwrap();
    run(code.finish(&READY, &mut memory)).unwrap()
}

/// Materialization preserves unpaired surrogates and interns identical
/// constants by content. Each realm uses its own IDs for the same program.
#[test]
fn decoded_names_and_literals() {
    let a = Text { start: 0, len: 2 };
    let b = Text { start: 2, len: 2 };
    let code = program(
        Goal::Script,
        &[0xd800, 0, 0xd800, 0],
        &[Constant::String(a), Constant::String(b), Constant::Null],
        &[],
    );
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let first = run(intern_text(&READY, &mut budget, &mut heap, &code, a)).unwrap();
    let second = run(intern_name(
        &READY,
        &mut budget,
        &mut heap,
        &code,
        ConstantId(1),
    ))
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(heap.string(first).unwrap(), &[0xd800, 0]);
    for bad in [ConstantId(2), ConstantId(3)] {
        assert_eq!(
            run(intern_name(&READY, &mut budget, &mut heap, &code, bad)),
            Err(Fault::InvalidState)
        );
    }
    let mut budget = Budget::new(&Policy::default());
    let mut other = Heap::new();
    run(other.reserve(&READY, &mut budget, 1, 0)).unwrap();
    other.create_symbol(&READY, &mut budget, None).unwrap();
    let third = run(intern_text(&READY, &mut budget, &mut other, &code, a)).unwrap();
    assert_ne!(first, third);
    assert_eq!(heap.string(first), other.string(third));
}

/// A duplicate literal needs no growth, even without a nearby declaration.
/// A different last unit must still acquire both buffers and roll back on drop.
#[test]
fn literal_without_spare_storage() {
    use jillclimb_policy::Resource;

    let units = [0xd804, 0, 0xdfff, 0xd804, 0, 0xdffe];
    let first = Text { start: 0, len: 3 };
    let other = Text { start: 3, len: 3 };
    let lone = Text { start: 0, len: 1 };
    let code = program(Goal::Script, &units, &[Constant::String(first)], &[]);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let unit = run(intern_text(
            &Local::RefuseSlots,
            &mut budget,
            &mut heap,
            &code,
            lone,
        ))
        .unwrap();
        assert_eq!(heap.string(unit).unwrap(), &units[..1]);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let id = run(intern_text(&READY, &mut budget, &mut heap, &code, first)).unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        for host in [
            &Local::RefuseSlots,
            &Local::ShortUnits,
            &Local::PendingUnits,
        ] {
            assert_eq!(
                run(intern_name(
                    host,
                    &mut budget,
                    &mut heap,
                    &code,
                    ConstantId(0)
                )),
                Ok(id)
            );
            {
                let next = pin!(intern_text(host, &mut budget, &mut heap, &code, other));
                let outcome = next.poll(&mut Context::from_waker(Waker::noop()));
                match host {
                    Local::RefuseSlots => {
                        assert_eq!(outcome, Poll::Ready(Err(Fault::Host(fmt::Error))))
                    }
                    Local::ShortUnits => assert_eq!(outcome, Poll::Ready(Err(Fault::Capacity))),
                    Local::PendingUnits => assert!(outcome.is_pending()),
                    Local::Ready => unreachable!(),
                }
            }
            assert_eq!(heap.slot_count().unwrap(), 1);
            assert_eq!(heap.string(id).unwrap(), &units[..3]);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
        }
        let next = run(intern_text(&READY, &mut budget, &mut heap, &code, other)).unwrap();
        assert_ne!(next, id);
        assert_eq!(heap.string(next).unwrap(), &units[3..]);
    }
}

/// An exact declaration can reuse full storage. A one-unit difference
/// must take the ordinary fallible path and preserve rollback on drop.
#[test]
fn declared_name_with_no_spare_storage() {
    use jillclimb_policy::Resource;

    let units = [0xd800, 0, 0xdfff, 65, 0xd800, 0, 0xdfff, 66];
    let code = program(
        Goal::Script,
        &units,
        &[
            Constant::String(Text { start: 0, len: 4 }),
            Constant::String(Text { start: 4, len: 4 }),
        ],
        &[],
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let key = run(intern_name(
            &READY,
            &mut budget,
            &mut heap,
            &code,
            ConstantId(0),
        ))
        .unwrap();
        let mut env = Environments::<Local>::new();
        run(env.reserve(&READY, &mut budget, 1)).unwrap();
        let scope = EnvironmentId::GLOBAL;
        env.create(&READY, &mut budget, scope, key, BindingKind::Mutable)
            .unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope,
        };
        for host in [
            &Local::RefuseSlots,
            &Local::ShortUnits,
            &Local::PendingUnits,
        ] {
            b.host = host;
            assert_eq!(run(b.operand_name(&code, ConstantId(0))), Ok(key));
            {
                let next = pin!(b.operand_name(&code, ConstantId(1)));
                let result = next.poll(&mut Context::from_waker(Waker::noop()));
                match host {
                    Local::RefuseSlots => {
                        assert_eq!(result, Poll::Ready(Err(Fault::Host(fmt::Error))))
                    }
                    Local::ShortUnits => assert_eq!(result, Poll::Ready(Err(Fault::Capacity))),
                    Local::PendingUnits => assert!(result.is_pending()),
                    Local::Ready => unreachable!(),
                }
            }
            assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);

            assert_eq!(b.heap.find(b.host, b.budget, &units[4..]).unwrap(), None);
        }
        b.host = &READY;
        let other = run(b.operand_name(&code, ConstantId(1))).unwrap();
        assert_ne!(other, key);
        assert_eq!(b.heap.string(other).unwrap(), &units[4..]);
    }
}

/// A live own global key can serve nested operands without a reservation.
/// A different interior unit must reach the checked, cancellable host path.
#[test]
fn global_name_with_no_spare_units() {
    use jillclimb_policy::Resource;

    let mut units = [65; 24];
    units[5] = 0xd800;
    units[17] = 0xd801;
    let code = program(
        Goal::Script,
        &units,
        &[
            Constant::String(Text { start: 0, len: 12 }),
            Constant::String(Text { start: 12, len: 12 }),
        ],
        &[],
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut env, mut budget) = global_with(&policy);
        let key = heap.intern(&READY, &mut budget, &units[..12]).unwrap();
        let global = heap.intrinsic(Intrinsic::Global).unwrap();
        assert!(
            heap.define(
                &READY,
                &mut budget,
                global,
                PropertyKey::String(key),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        run(env.reserve(&READY, &mut budget, 1)).unwrap();
        let scope = env
            .nest_checked(&READY, &mut budget, EnvironmentId::GLOBAL)
            .unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let mut b = Bindings {
            host: &Local::ShortUnits,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope,
        };
        let start = b.budget.used(Resource::Fuel);
        assert_eq!(run(b.operand_name(&code, ConstantId(0))), Ok(key));
        assert!(b.budget.used(Resource::Fuel) - start >= 12);
        assert_eq!(
            run(b.operand_name(&code, ConstantId(1))),
            Err(Fault::Capacity)
        );
        b.host = &Local::PendingUnits;
        {
            let next = pin!(b.operand_name(&code, ConstantId(1)));
            assert!(
                next.poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);

        b.host = &READY;
        let other = run(b.operand_name(&code, ConstantId(1))).unwrap();
        assert_ne!(other, key);
        assert_eq!(b.heap.string(key).unwrap(), &units[..12]);
        assert_eq!(b.heap.string(other).unwrap(), &units[12..]);
    }
}

/// A read-only key comparison needs only a cancellation signal.
/// Cancellation inside the comparison stays terminal and leaves storage alone.
#[test]
fn cancel_during_global_name_comparison() {
    use jillclimb_policy::Resource;

    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, _, mut budget) = global_with(&policy);
        let key = heap.intern(&READY, &mut budget, &[65, 66]).unwrap();
        let global = heap.intrinsic(Intrinsic::Global).unwrap();
        assert!(
            heap.define(
                &READY,
                &mut budget,
                global,
                PropertyKey::String(key),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        let cancel = Signal(AtomicBool::new(false));
        let bytes = budget.used(Resource::MemoryBytes);
        let slots = heap.slot_count().unwrap();
        let result = heap.nearby_global_name(
            &cancel,
            &mut budget,
            heap.realm(),
            usize::MAX,
            |budget, candidate| {
                assert_eq!(candidate, [65, 66]);
                budget.spend(&cancel, Resource::Fuel, 1)?;
                cancel.0.store(true, Relaxed);
                budget.spend(&cancel, Resource::Fuel, 1)?;
                Ok(true)
            },
        );
        assert_eq!(result, Err(Fault::Cancelled));
        cancel.0.store(false, Relaxed);
        assert_eq!(budget.check(&READY), Err(Fault::Cancelled));
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(heap.string(key).unwrap(), [65, 66]);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// A true final comparison cannot publish a value once cancelled.
#[test]
fn cancel_after_local_name_comparison() {
    use jillclimb_policy::Resource;

    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut env, mut budget) = global_with(&policy);
        let name = heap.intern_str(&READY, &mut budget, "local").unwrap();
        let scope = EnvironmentId::GLOBAL;
        run(env.reserve(&READY, &mut budget, 1)).unwrap();
        let id = env
            .create(&READY, &mut budget, scope, name, BindingKind::Mutable)
            .unwrap();
        env.initialize(&READY, &mut budget, id, Value::Null)
            .unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let cancel = Signal(AtomicBool::new(false));
        let result = env.nearby_name(&cancel, &mut budget, scope, 10, |_, candidate| {
            assert_eq!(candidate, name);
            cancel.0.store(true, Relaxed);
            Ok(true)
        });
        assert!(matches!(result, Err(Fault::Cancelled)));
        cancel.0.store(false, Relaxed);
        assert_eq!(budget.check(&READY), Err(Fault::Cancelled));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(env.get(id), Ok(Some(Value::Null)));
    }
}

/// A matching current declaration supplies its direct value only after
/// initialization. Changing it to a live export ends direct reads.
#[test]
fn current_value_follows_initialization_and_linkage() {
    let units = [65, 66, 67];
    let code = program(
        Goal::Module,
        &units,
        &[Constant::String(Text { start: 0, len: 3 })],
        &[],
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut env, mut budget) = global_with(&policy);
        let key = heap.intern(&READY, &mut budget, &units).unwrap();
        run(env.reserve(&READY, &mut budget, 4)).unwrap();
        let scope = env.nest_module(&READY, &mut budget, 0).unwrap();
        let id = env
            .create(&READY, &mut budget, scope, key, BindingKind::Mutable)
            .unwrap();
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope,
        };
        let current = |b: &mut Bindings<'_, Local>| {
            let operand = run(b.operand(&code, ConstantId(0))).unwrap();
            assert_eq!(operand.name(), key);
            operand.into_local()
        };
        assert_eq!(current(&mut b), None);
        b.initialize(key, Value::Undefined).unwrap();
        assert_eq!(current(&mut b), Some(Value::Undefined));
        let before = Value::Number(3.0);
        assert_eq!(
            run(b.store(key, before, true)).unwrap(),
            Access::Value(before)
        );
        assert_eq!(current(&mut b), Some(before));
        let mut batch = b.heap.batch();
        let cell = batch
            .create_export(b.host, b.budget, id.index(), Some(before))
            .unwrap();
        b.env.link_export(b.host, b.budget, id, cell).unwrap();
        batch.commit();
        assert_eq!(current(&mut b), None);
        let after = Value::Number(7.0);
        assert_eq!(
            run(b.store(key, after, true)).unwrap(),
            Access::Value(after)
        );
        b.scope = b.env.nest_module(b.host, b.budget, 1).unwrap();
        b.env
            .create(b.host, b.budget, b.scope, key, BindingKind::Import(id))
            .unwrap();
        assert_eq!(current(&mut b), None);
        assert_eq!(b.load(key, false).unwrap(), Access::Value(after));
    }
}

fn callee(heap: &mut Heap<Local>, budget: &mut Budget) -> jillclimb_value::ObjectId {
    heap.create_object(
        &READY,
        budget,
        ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: None,
        },
        None,
    )
    .unwrap()
}

fn global() -> (OwnedHeap<Local>, Environments<Local>, OwnedBudget) {
    global_with(&Policy::default())
}

fn global_with(policy: &Policy) -> (OwnedHeap<Local>, Environments<Local>, OwnedBudget) {
    let mut budget = Budget::new(policy);
    (
        rooted_heap(&mut budget),
        Environments::<Local>::new(),
        budget,
    )
}

fn rooted_heap(budget: &mut Budget) -> OwnedHeap<Local> {
    let mut heap = Heap::new();
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    run(heap.reserve(&READY, budget, roots + 9, 12)).unwrap();
    heap.initialize_roots(&READY, budget).unwrap();
    for name in [Intrinsic::Global, Intrinsic::TypeErrorPrototype] {
        let root = heap
            .create_object(&READY, budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(name, root).unwrap();
    }
    heap
}

fn assert_type_error(heap: &Heap<Local>, access: Access) {
    let Access::Throw(Value::Object(id)) = access else {
        panic!("expected intrinsic error, got {access:?}");
    };
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Error);
    assert_eq!(
        heap.prototype(id).unwrap(),
        Some(heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
}

/// Each global declaration prologue publishes into its own lexical and
/// object environments. Nested references cannot escape to another global.
#[test]
fn separate_global_roots() {
    use jillclimb_bytecode::{Declaration as D, Target};
    use jillclimb_value::RealmId;

    let (mut heap, mut env, mut budget) = global();
    let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let y = heap.intern_str(&READY, &mut budget, "y").unwrap();
    run(env.reserve(&READY, &mut budget, 4)).unwrap();
    run(heap.reserve(&READY, &mut budget, Intrinsic::ALL.len() + 2, 0)).unwrap();
    let mut batch = heap.batch();
    let child = batch
        .append_roots(&READY, &mut budget, env.next_index().unwrap())
        .unwrap();
    let object = batch
        .create_object(&READY, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    batch.install_intrinsic(Intrinsic::Global, object).unwrap();
    let root = env.create_global(&READY, &mut budget, child).unwrap();
    batch.commit();
    let nested = env.nest_checked(&READY, &mut budget, root).unwrap();
    assert_eq!(env.realm(nested), Ok(child));
    assert_eq!(env.outer(root), Ok(None));

    let program = prologue(Goal::Script, &[(b'x', D::Var), (b'y', D::Let)]);
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: root,
    };
    // A stale selection must not split one prologue between two realms.
    for (scope, active) in [(root, RealmId::PRIMARY), (EnvironmentId::GLOBAL, child)] {
        b.scope = scope;
        b.heap.enter_realm(active).unwrap();
        let global = b.heap.intrinsic(Intrinsic::Global).unwrap();
        let slots = b.heap.slot_count().unwrap();
        assert_eq!(
            run(b.instantiate(&program, Target(0))),
            Err(Fault::InvalidState)
        );
        assert_eq!(b.heap.slot_count(), Ok(slots));
        assert_eq!(b.env.own(b.host, b.budget, scope, y), Ok(None));
        assert!(
            b.heap
                .own(b.host, b.budget, global, PropertyKey::String(x))
                .unwrap()
                .is_none()
        );
    }
    for (scope, realm, value) in [
        (root, child, Value::Null),
        (EnvironmentId::GLOBAL, RealmId::PRIMARY, Value::Number(4.0)),
    ] {
        b.scope = scope;
        b.heap.enter_realm(realm).unwrap();
        assert_eq!(run(b.instantiate(&program, Target(0))), Ok(Ok(Target(2))));
        run(b.store(x, value, true)).unwrap();
        b.initialize(y, value).unwrap();
        assert_eq!(b.load(y, false), Ok(Access::Value(value)));
        assert_eq!(b.load(x, false), Ok(Access::Value(value)));
    }
    b.scope = nested;
    b.heap.enter_realm(child).unwrap();
    assert_eq!(b.load(x, false), Ok(Access::Value(Value::Null)));
    assert_eq!(b.load(y, false), Ok(Access::Value(Value::Null)));
    assert!(matches!(b.reference(x, Some(0)), Err(Fault::InvalidState)));
    assert_eq!(
        b.env.eval_conflict(b.host, b.budget, nested, root, y),
        Ok(true)
    );
}

/// Missing, initialized and uninitialized names behave differently in
/// strict writes and typeof. Lexicals mask configurable properties.
#[test]
fn local_and_global() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "unknown").unwrap();
    run(env.reserve(&READY, &mut budget, 1)).unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Undefined));
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        run(b.store(name, Value::Null, true)).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        run(b.store(name, Value::Null, false)).unwrap(),
        Access::Value(Value::Null)
    );
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Null));
    assert!(b.delete(name).unwrap());
    run(b.store(name, Value::Null, false)).unwrap();
    b.env
        .create(b.host, b.budget, b.scope, name, BindingKind::Immutable)
        .unwrap();
    assert_eq!(
        b.load(name, true).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert!(!b.delete(name).unwrap());
    b.initialize(name, Value::Undefined).unwrap();
    let write = run(b.store(name, Value::Null, false)).unwrap();
    assert_type_error(b.heap, write);
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Value(Value::Undefined)
    );
}

/// Read-only global properties ignore sloppy writes, reject strict
/// writes, and cannot be deleted when non-configurable.
#[test]
fn global_attributes() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "locked").unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let data = Descriptor {
        enumerable: true,
        configurable: false,
        kind: Kind::Data {
            value: Value::Null,
            writable: false,
        },
    };
    assert!(
        heap.define(
            &READY,
            &mut budget,
            global,
            PropertyKey::String(name),
            data.into()
        )
        .unwrap()
    );
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    assert_eq!(
        run(b.store(name, Value::Undefined, true)).unwrap(),
        Access::Error(ErrorKind::Type)
    );
    assert_eq!(
        run(b.store(name, Value::Undefined, false)).unwrap(),
        Access::Value(Value::Undefined)
    );
    assert_eq!(b.load(name, true).unwrap(), Access::Value(Value::Null));
    assert!(!b.delete(name).unwrap());
}

/// Namespace aliases and imports see a single live cell. A write to
/// an import is immutable even before its target leaves the TDZ.
#[test]
fn live_module_bindings() {
    for limits in [Policy::default(), Policy::permissive()] {
        for kind in [BindingKind::Mutable, BindingKind::Immutable] {
            let mut budget = Budget::new(&limits);
            let mut env = Environments::<Local>::new();
            run(env.reserve(&READY, &mut budget, 6)).unwrap();
            let module = env.nest_module(&READY, &mut budget, 0).unwrap();
            let caller = env.nest_module(&READY, &mut budget, 1).unwrap();
            let mut heap = rooted_heap(&mut budget);
            let name = heap.intern_str(&READY, &mut budget, "cell").unwrap();
            let target = env.create(&READY, &mut budget, module, name, kind).unwrap();
            let alias = env
                .create(
                    &READY,
                    &mut budget,
                    caller,
                    name,
                    BindingKind::Import(target),
                )
                .unwrap();
            let mut batch = heap.batch();
            let cell = batch
                .create_export(
                    &READY,
                    &mut budget,
                    target.index(),
                    env.get(target).unwrap(),
                )
                .unwrap();
            assert_eq!(
                env.link_export(&READY, &mut budget, alias, cell),
                Err(Fault::InvalidState)
            );
            env.link_export(&READY, &mut budget, target, cell).unwrap();
            batch.commit();
            assert_eq!(env.export(target).unwrap(), Some(cell));
            assert_eq!(env.export(alias).unwrap(), None);
            let mut b = Bindings {
                host: &READY,
                budget: &mut budget,
                heap: &mut heap,
                env: &mut env,
                scope: caller,
            };
            let uninitialized = Access::Error(ErrorKind::Reference);
            assert_eq!(b.load(name, true).unwrap(), uninitialized);
            let write = run(b.store(name, Value::Null, true)).unwrap();
            assert_type_error(b.heap, write);
            assert_eq!(b.initialize(name, Value::Null), Err(Fault::InvalidState));
            b.scope = module;
            assert_eq!(
                run(b.store(name, Value::Null, true)).unwrap(),
                uninitialized
            );
            b.initialize(name, Value::Undefined).unwrap();
            assert_eq!(b.initialize(name, Value::Null), Err(Fault::InvalidState));
            let write = run(b.store(name, Value::Number(9.0), true)).unwrap();
            let current = if kind == BindingKind::Mutable {
                assert_eq!(write, Access::Value(Value::Number(9.0)));
                Value::Number(9.0)
            } else {
                assert_type_error(b.heap, write);
                Value::Undefined
            };
            b.scope = caller;
            assert_eq!(b.load(name, false).unwrap(), Access::Value(current));
            assert_eq!(b.heap.export(cell).unwrap(), Some(current));
            let write = run(b.store(name, Value::Null, false)).unwrap();
            assert_type_error(b.heap, write);
        }
    }
}

/// An export index alone grants no access. A direct binding in another
/// module cannot initialize, read or write the same-named owner's cell.
#[test]
fn module_cell_requires_the_owning_binding() {
    for limits in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&limits);
        let mut env = Environments::<Local>::new();
        run(env.reserve(&READY, &mut budget, 4)).unwrap();
        let first = env.nest_module(&READY, &mut budget, 0).unwrap();
        let second = env.nest_module(&READY, &mut budget, 1).unwrap();
        let mut heap = Heap::new();
        run(heap.reserve(&READY, &mut budget, 2, 4)).unwrap();
        let name = heap.intern_str(&READY, &mut budget, "cell").unwrap();
        let owner = env
            .create(&READY, &mut budget, first, name, BindingKind::Mutable)
            .unwrap();
        let other = env
            .create(&READY, &mut budget, second, name, BindingKind::Mutable)
            .unwrap();
        let mut batch = heap.batch();
        let cell = batch
            .create_export(&READY, &mut budget, owner.index(), None)
            .unwrap();
        env.link_export(&READY, &mut budget, owner, cell).unwrap();
        batch.commit();
        // A link stored by the environment may disagree with the heap.
        env.link_export(&READY, &mut budget, other, cell).unwrap();
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: second,
        };
        assert_eq!(b.initialize(name, Value::Null), Err(Fault::InvalidState));
        assert_eq!(b.heap.export(cell), Ok(None));
        b.scope = first;
        let value = Value::Boolean(true);
        b.initialize(name, value).unwrap();
        b.scope = second;
        assert_eq!(b.load(name, true), Err(Fault::InvalidState));
        assert_eq!(
            run(b.store(name, Value::Null, false)),
            Err(Fault::InvalidState)
        );
        b.scope = first;
        assert_eq!(b.load(name, false), Ok(Access::Value(value)));
    }
}

/// One class evaluation creates fresh private identities. A redeclaration
/// rolls back the whole group without shadowing an enclosing identity.
#[test]
fn class_prologue() {
    use jillclimb_bytecode::Target;

    let name = ConstantId(0);
    let declare = Instruction::Declare {
        name,
        kind: jillclimb_bytecode::Declaration::PrivateName,
    };
    let build = |instructions: &[Instruction]| {
        program(
            Goal::Script,
            &[35, 120],
            &[Constant::String(Text { start: 0, len: 2 })],
            instructions,
        )
    };
    let script = build(&[Instruction::EnterScope, declare]);
    let duplicate = build(&[Instruction::EnterScope, declare, declare]);
    let (mut heap, mut env, mut budget) = global();
    let key = heap.intern_str(&READY, &mut budget, "#x").unwrap();
    run(env.reserve(&READY, &mut budget, 6)).unwrap();
    let class = env
        .nest_checked(&READY, &mut budget, EnvironmentId::GLOBAL)
        .unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    assert_eq!(
        run(b.instantiate(&script, Target(0))),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        run(b.instantiate(&script, Target(1))),
        Err(Fault::InvalidState)
    );
    assert_eq!(b.private(key), Err(Fault::InvalidState));
    b.scope = class;
    assert_eq!(run(b.instantiate(&script, Target(1))), Ok(Ok(Target(2))));
    let first = b.private(key).unwrap();
    // An operand from a second program resolves by exact UTF-16 content.
    let operands = program(
        Goal::Script,
        &[35, 121, 35, 120],
        &[
            Constant::String(Text { start: 0, len: 2 }),
            Constant::String(Text { start: 2, len: 1 }),
            Constant::String(Text { start: 2, len: 2 }),
            Constant::Null,
        ],
        &[],
    );
    let count = b.heap.slot_count().unwrap();
    for index in [0, 1, 3, 4] {
        assert_eq!(
            b.private_operand(&operands, ConstantId(index)),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(b.private_operand(&operands, ConstantId(2)), Ok(first));
    assert_eq!(b.heap.slot_count(), Ok(count));
    assert_eq!(b.load(key, true).unwrap(), Access::Value(Value::Undefined));
    b.scope = b.env.nest_checked(b.host, b.budget, class).unwrap();
    assert_eq!(
        run(b.instantiate(&duplicate, Target(1))),
        Ok(Err(ErrorKind::Syntax))
    );
    assert_eq!(b.private(key), Ok(first));
    assert_eq!(run(b.instantiate(&script, Target(1))), Ok(Ok(Target(2))));
    let second = b.private(key).unwrap();
    assert_ne!(second, first);
    assert_eq!(b.private_operand(&operands, ConstantId(2)), Ok(second));
}

/// Global declarations publish as a group. Duplicate var declarations
/// create one non-configurable property and never reset an existing value.
#[test]
fn script_prologues() {
    let (mut heap, mut env, mut budget) = global();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    let x = b.heap.intern_str(b.host, b.budget, "x").unwrap();
    let y = b.heap.intern_str(b.host, b.budget, "y").unwrap();
    let vars = Instruction::Declare {
        name: ConstantId(0),
        kind: jillclimb_bytecode::Declaration::Var,
    };
    let first = Instruction::Declare {
        name: ConstantId(0),
        kind: jillclimb_bytecode::Declaration::Let,
    };
    let second = Instruction::Declare {
        name: ConstantId(1),
        kind: jillclimb_bytecode::Declaration::Const,
    };
    let names = [
        Constant::String(Text { start: 0, len: 1 }),
        Constant::String(Text { start: 1, len: 1 }),
    ];
    let make = |decls: &[Instruction]| program(Goal::Script, &[120, 121], &names, decls);
    let pc = jillclimb_bytecode::Target(0);
    let code = make(&[vars, vars]);
    assert_eq!(
        run(b.instantiate(&code, pc)).unwrap(),
        Ok(jillclimb_bytecode::Target(2))
    );
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Undefined));
    assert!(!b.delete(x).unwrap());
    run(b.store(x, Value::Null, true)).unwrap();
    run(b.instantiate(&code, pc)).unwrap().unwrap();
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Null));
    assert_eq!(
        run(b.instantiate(&make(&[second, first]), pc)).unwrap(),
        Err(ErrorKind::Syntax)
    );
    assert!(b.env.own(b.host, b.budget, b.scope, y).unwrap().is_none());
    run(b.instantiate(&make(&[second]), pc)).unwrap().unwrap();
    assert_eq!(
        b.load(y, true).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
}

/// An already interned declaration needs a hash and a full comparison,
/// but no third pass to stage a writable copy. Its binding is still fresh.
#[test]
fn reused_declaration_spelling_does_not_copy() {
    use jillclimb_bytecode::{Declaration, Target};
    use jillclimb_policy::Resource;

    let units = [u16::from(b'x'); 257];
    let code = program(
        Goal::Script,
        &units,
        &[Constant::String(Text { start: 0, len: 257 })],
        &[Instruction::Declare {
            name: ConstantId(0),
            kind: Declaration::Let,
        }],
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut env, mut budget) = global_with(&policy);
        run(heap.reserve(&READY, &mut budget, 2, 2 * units.len())).unwrap();
        let name = heap.intern(&READY, &mut budget, &units).unwrap();
        let count = heap.slot_count().unwrap();
        let before = budget.used(Resource::Fuel);
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: EnvironmentId::GLOBAL,
        };
        assert_eq!(run(b.instantiate(&code, Target(0))), Ok(Ok(Target(1))));
        let spent = b.budget.used(Resource::Fuel) - before;
        assert!(spent < 3 * units.len(), "{spent}");
        assert_eq!(b.heap.slot_count(), Ok(count));
        assert_eq!(b.load(name, false), Ok(Access::Error(ErrorKind::Reference)));
        b.initialize(name, Value::Null).unwrap();
        assert_eq!(
            run(b.instantiate(&code, Target(0))),
            Ok(Err(ErrorKind::Syntax))
        );
        assert_eq!(b.load(name, false), Ok(Access::Value(Value::Null)));
    }
}

/// A new declaration hashes and stages one immutable spelling. An unrelated
/// key of equal length cannot force another hash or acquire the new binding.
#[test]
fn new_declaration_spelling_is_hashed_once() {
    use jillclimb_bytecode::{Declaration, Target};
    use jillclimb_policy::Resource;

    let units = [u16::from(b'x'); 257];
    let other = [u16::from(b'y'); 257];
    let code = program(
        Goal::Script,
        &units,
        &[Constant::String(Text { start: 0, len: 257 })],
        &[Instruction::Declare {
            name: ConstantId(0),
            kind: Declaration::Let,
        }],
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut env, mut budget) = global_with(&policy);
        run(heap.reserve(&READY, &mut budget, 2, 2 * units.len())).unwrap();
        let prior = heap.intern(&READY, &mut budget, &other).unwrap();
        let count = heap.slot_count().unwrap();
        let before = budget.used(Resource::Fuel);
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: EnvironmentId::GLOBAL,
        };
        assert_eq!(run(b.instantiate(&code, Target(0))), Ok(Ok(Target(1))));
        let spent = b.budget.used(Resource::Fuel) - before;
        assert!(spent < 3 * units.len(), "{spent}");
        assert_eq!(b.heap.slot_count(), Ok(count + 1));
        assert_eq!(b.heap.string(prior).unwrap(), other);
        let name = b.heap.find(b.host, b.budget, &units).unwrap().unwrap();
        assert_ne!(name, prior);
        assert_eq!(b.env.own(b.host, b.budget, b.scope, prior), Ok(None));
        b.initialize(name, Value::Null).unwrap();
        assert_eq!(b.load(name, false), Ok(Access::Value(Value::Null)));
    }
}

/// Failure at the second or third host request drops all staged storage
/// and restores live charges before a retry of the entire declaration group.
#[test]
fn failed_instantiation_releases_all_replacements() {
    use jillclimb_bytecode::{Declaration, Target};
    use jillclimb_policy::Resource;

    let mut units = Vec::new();
    let mut constants = Vec::new();
    let mut declarations = Vec::new();
    for i in 0..8 {
        units.extend([120, 48 + u16::try_from(i).unwrap()]);
        constants.push(Constant::String(Text {
            start: i * 2,
            len: 2,
        }));
        declarations.push(Instruction::Declare {
            name: ConstantId(i),
            kind: Declaration::Let,
        });
    }
    let code = program(Goal::Script, &units, &constants, &declarations);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let mut env = Environments::<Local>::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        run(heap.reserve(&READY, &mut budget, roots + 1, 0)).unwrap();
        heap.initialize_roots(&READY, &mut budget).unwrap();
        let id = heap
            .create_object(&READY, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::Global, id).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: EnvironmentId::GLOBAL,
        };
        for host in [
            &Local::RefuseSlots,
            &Local::ShortUnits,
            &Local::PendingUnits,
        ] {
            b.host = host;
            {
                let future = pin!(b.instantiate(&code, Target(0)));
                let result = future.poll(&mut Context::from_waker(Waker::noop()));
                match host {
                    Local::RefuseSlots => {
                        assert_eq!(result, Poll::Ready(Err(Fault::Host(fmt::Error))))
                    }
                    Local::ShortUnits => assert_eq!(result, Poll::Ready(Err(Fault::Capacity))),
                    Local::PendingUnits => assert!(result.is_pending()),
                    Local::Ready => unreachable!(),
                }
            }
            assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(
                b.env.nest_checked(b.host, b.budget, b.scope),
                Err(Fault::Capacity)
            );
            assert_eq!(b.heap.find(b.host, b.budget, &units[..2]).unwrap(), None);
        }
        b.host = &READY;
        assert_eq!(run(b.instantiate(&code, Target(0))).unwrap(), Ok(Target(8)));
    }
}

/// Every read of retained code must check the current host extent.
/// Even a short view after staging the first name must leave no declaration behind.
#[test]
fn shrinking_code_cannot_publish_a_partial_prologue() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jillclimb_bytecode::{Declaration, PatternHost, Target};
    use jillclimb_policy::Resource;

    #[derive(Default)]
    struct Reads {
        count: AtomicUsize,
        short_at: AtomicUsize,
    }

    struct View<'a> {
        bytes: Vec<u8>,
        reads: &'a Reads,
    }

    impl AsRef<[u8]> for View<'_> {
        fn as_ref(&self) -> &[u8] {
            let read = self.reads.count.fetch_add(1, Ordering::Relaxed) + 1;
            if read == self.reads.short_at.load(Ordering::Relaxed) {
                return &[];
            }
            &self.bytes
        }
    }

    impl AsMut<[u8]> for View<'_> {
        fn as_mut(&mut self) -> &mut [u8] {
            &mut self.bytes
        }
    }

    impl Host for &Reads {
        type Error = fmt::Error;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl PatternHost for &Reads {
        type Error = <Self as Host>::Error;
        type PatternBuffer = <Local as PatternHost>::PatternBuffer;

        async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
            READY.regexp_pattern(count).await
        }
    }

    impl<'a> ImageHost for &'a Reads {
        type Error = <Self as Host>::Error;
        type BytecodeBuffer = View<'a>;
        async fn bytecode_buffer(&self, bytes: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
            Ok(View {
                bytes: READY.bytecode_buffer(bytes).await?,
                reads: self,
            })
        }
    }

    impl VerificationHost for &Reads {
        type Error = <Self as Host>::Error;
        type VerificationSlots = <Local as VerificationHost>::VerificationSlots;

        async fn verification_slots(
            &self,
            n: usize,
        ) -> Result<Self::VerificationSlots, Self::Error> {
            READY.verification_slots(n).await
        }
    }

    let units = [97, 98, 99, 100];
    let code = program(
        Goal::Script,
        &units,
        &[
            Constant::String(Text { start: 0, len: 2 }),
            Constant::String(Text { start: 2, len: 2 }),
        ],
        &[
            Instruction::Declare {
                name: ConstantId(0),
                kind: Declaration::Let,
            },
            Instruction::Declare {
                name: ConstantId(1),
                kind: Declaration::GlobalFunction,
            },
        ],
    );
    for limits in [Policy::default(), Policy::permissive()] {
        let reads = Reads::default();
        let storage = &reads;
        let mut memory = Budget::new(&limits);
        let retained = run(code.duplicate(&storage, &mut memory)).unwrap();
        let attempt = |short_at: usize| {
            let (mut heap, mut env, mut budget) = global_with(&limits);
            run(env.reserve(&READY, &mut budget, 1)).unwrap();
            let mut b = Bindings {
                host: &READY,
                budget: &mut budget,
                heap: &mut heap,
                env: &mut env,
                scope: EnvironmentId::GLOBAL,
            };
            let slots = b.heap.slot_count().unwrap();
            let bytes = b.budget.used(Resource::MemoryBytes);
            reads.count.store(0, Ordering::Relaxed);
            reads.short_at.store(short_at, Ordering::Relaxed);
            let result = run(b.instantiate(retained.program(), Target(0)));
            let observed = reads.count.load(Ordering::Relaxed);
            if short_at == 0 {
                assert_eq!(result, Ok(Ok(Target(2))));
            } else {
                assert!(observed >= short_at);
                assert_eq!(result, Err(Fault::InvalidState), "view {short_at}");
                assert_eq!(b.heap.slot_count(), Ok(slots));
                assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);
                assert_eq!(b.heap.find(b.host, b.budget, &units[..2]), Ok(None));
                assert_eq!(b.heap.find(b.host, b.budget, &units[2..]), Ok(None));
                reads.short_at.store(0, Ordering::Relaxed);
                assert_eq!(
                    run(b.instantiate(retained.program(), Target(0))),
                    Ok(Ok(Target(2)))
                );
            }
            let local = b.heap.find(b.host, b.budget, &units[..2]).unwrap().unwrap();
            let function = b.heap.find(b.host, b.budget, &units[2..]).unwrap().unwrap();
            b.initialize(local, Value::Null).unwrap();
            assert_eq!(b.load(local, false), Ok(Access::Value(Value::Null)));
            assert_eq!(b.load(function, false), Ok(Access::Value(Value::Undefined)));
            observed
        };
        let count = attempt(0);
        assert!(count > 0);
        for index in 1..=count {
            attempt(index);
        }
        drop(retained);
        assert_eq!(memory.used(Resource::MemoryBytes), 0);
    }
}

/// A closure and a mapped arguments index share one cell. Deleting the
/// index detaches that property but keeps the captured parameter live.
#[test]
fn mapped_parameters_and_capture() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "arg").unwrap();
    let index = heap.intern_index(&READY, &mut budget, 0).unwrap();
    run(env.reserve(&READY, &mut budget, 3)).unwrap();
    let callee = callee(&mut heap, &mut budget);
    let params = env
        .nest_callee(
            &READY,
            &mut budget,
            EnvironmentId::GLOBAL,
            callee,
            Value::Null,
            None,
        )
        .unwrap();
    let binding = env
        .create(&READY, &mut budget, params, name, BindingKind::Mutable)
        .unwrap();
    env.initialize(&READY, &mut budget, binding, Value::Null)
        .unwrap();
    let capture = env.nest_checked(&READY, &mut budget, params).unwrap();
    let mut batch = heap.batch();
    let args = batch
        .create_object(
            &READY,
            &mut budget,
            ObjectKind::Arguments { mapped: true },
            None,
        )
        .unwrap();
    let key = PropertyKey::String(index);
    assert!(
        batch
            .define(
                &READY,
                &mut budget,
                args,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let mut map = batch.parameter_map(args, params.index()).unwrap();
    run(
        env.map_arguments(&READY, &mut budget, params, |meter: &mut Budget, id| {
            assert_eq!(id, name);
            map.link(&READY, meter, index).map(Some)
        }),
    )
    .unwrap();
    batch.commit();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: capture,
    };
    run(b.store(name, Value::Boolean(true), true)).unwrap();
    assert!(matches!(
        b.heap
            .own(b.host, b.budget, args, key)
            .unwrap()
            .unwrap()
            .kind,
        Kind::Data {
            value: Value::Boolean(true),
            ..
        }
    ));
    assert!(
        b.heap
            .define(
                b.host,
                b.budget,
                args,
                key,
                jillclimb_property::Partial::value(Value::Undefined)
            )
            .unwrap()
    );
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Value(Value::Undefined)
    );
    assert!(b.heap.delete(b.host, b.budget, args, key).unwrap());
    run(b.store(name, Value::Number(3.0), false)).unwrap();
    assert_eq!(
        b.load(name, false).unwrap(),
        Access::Value(Value::Number(3.0))
    );
    assert!(b.heap.own(b.host, b.budget, args, key).unwrap().is_none());
}

fn prologue(goal: Goal, names: &[(u8, jillclimb_bytecode::Declaration)]) -> Program<Vec<u8>> {
    let mut units = Vec::new();
    let mut constants = Vec::new();
    let mut instructions = Vec::new();
    for &(name, kind) in names {
        let start = u32::try_from(units.len()).unwrap();
        units.push(u16::from(name));
        constants.push(Constant::String(Text { start, len: 1 }));
        instructions.push(Instruction::Declare {
            name: ConstantId(start),
            kind,
        });
    }
    program(goal, &units, &constants, &instructions)
}

/// Sloppy eval may extend its caller's variable environment. An
/// intervening lexical blocks hoisting and aborts the whole group.
#[test]
fn direct_eval_in_a_function() {
    use jillclimb_bytecode::{Declaration as D, Target};
    let (mut heap, mut env, mut budget) = global();
    let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let y = heap.intern_str(&READY, &mut budget, "y").unwrap();
    let z = heap.intern_str(&READY, &mut budget, "z").unwrap();
    run(env.reserve(&READY, &mut budget, 10)).unwrap();
    let function = callee(&mut heap, &mut budget);
    let caller = env
        .nest_callee(
            &READY,
            &mut budget,
            EnvironmentId::GLOBAL,
            function,
            Value::Null,
            None,
        )
        .unwrap();
    let block = env.nest_checked(&READY, &mut budget, caller).unwrap();
    let base = env.nest_checked(&READY, &mut budget, block).unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: block,
    };
    run(b.instantiate(&prologue(Goal::Script, &[(b'x', D::Let)]), Target(0)))
        .unwrap()
        .unwrap();
    b.initialize(x, Value::Number(4.0)).unwrap();
    b.scope = base;
    assert_eq!(
        run(b.instantiate_eval(&prologue(Goal::Eval, &[]), caller)),
        Ok(Ok(Target(0)))
    );
    let invalid = prologue(
        Goal::Eval,
        &[(b'y', D::Var), (b'z', D::Let), (b'x', D::Var)],
    );
    assert_eq!(
        run(b.instantiate_eval(&invalid, caller)),
        Ok(Err(ErrorKind::Syntax))
    );
    assert_eq!(b.env.own(b.host, b.budget, caller, y), Ok(None));
    assert_eq!(b.env.own(b.host, b.budget, base, z), Ok(None));
    let valid = prologue(
        Goal::Eval,
        &[(b'y', D::Var), (b'z', D::Const), (b'x', D::LegacyVar)],
    );
    assert_eq!(run(b.instantiate_eval(&valid, caller)), Ok(Ok(Target(3))));
    b.initialize(z, Value::Boolean(true)).unwrap();
    run(b.store(y, Value::Null, false)).unwrap();
    b.scope = caller;
    assert_eq!(b.load(y, false).unwrap(), Access::Value(Value::Null));
    assert_eq!(
        b.load(z, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(b.block_function_target(base, x), Ok(None));
    assert_eq!(b.env.own(b.host, b.budget, caller, x), Ok(None));
    assert!(b.delete(y).unwrap());
    let target = b.block_function_target(base, y).unwrap().unwrap();
    run(b.put_resolved(target, Value::Null, false)).unwrap();
    assert!(b.delete(y).unwrap());
    b.scope = base;
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Number(4.0)));
    assert_eq!(
        b.load(y, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert!(!b.delete(z).unwrap());
}

/// Strict eval keeps variables local. Sloppy eval preserves existing
/// bindings but creates configurable properties for new global names.
#[test]
fn global_and_strict_eval() {
    use jillclimb_bytecode::{Declaration as D, Target};
    let (mut heap, mut env, mut budget) = global();
    let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let y = heap.intern_str(&READY, &mut budget, "y").unwrap();
    run(env.reserve(&READY, &mut budget, 10)).unwrap();
    let global = EnvironmentId::GLOBAL;
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: global,
    };
    let var_x = prologue(Goal::Script, &[(b'x', D::Var)]);
    run(b.instantiate(&var_x, Target(0))).unwrap().unwrap();
    run(b.store(x, Value::Number(9.0), true)).unwrap();
    b.scope = b.env.nest_checked(b.host, b.budget, global).unwrap();
    assert!(matches!(
        run(b.instantiate_eval(&var_x, b.scope)),
        Err(Fault::InvalidState)
    ));
    let var_x = prologue(Goal::Eval, &[(b'x', D::Var)]);
    run(b.instantiate_eval(&var_x, b.scope)).unwrap().unwrap();
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Undefined));
    b.scope = b.env.nest_checked(b.host, b.budget, global).unwrap();
    let var_y = prologue(Goal::Eval, &[(b'y', D::Var), (b'x', D::Var)]);
    run(b.instantiate_eval(&var_y, global)).unwrap().unwrap();
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Number(9.0)));
    assert!(!b.delete(x).unwrap());
    assert!(b.delete(y).unwrap());
    b.scope = b.env.nest_checked(b.host, b.budget, global).unwrap();
    run(b.instantiate_eval(
        &prologue(Goal::Eval, &[(b'x', D::Let), (b'y', D::GlobalFunction)]),
        global,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(
        b.load(x, true).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    b.scope = global;
    assert_eq!(b.load(x, false).unwrap(), Access::Value(Value::Number(9.0)));
    assert!(b.delete(y).unwrap());
}

/// A legacy block function silently skips a forbidden global. A
/// top-level function throws before publishing any lexical or property.
#[test]
fn restricted_global_functions() {
    use jillclimb_bytecode::{Declaration as D, Target};
    let (mut heap, mut env, mut budget) = global();
    let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let y = heap.intern_str(&READY, &mut budget, "y").unwrap();
    let object = heap.intrinsic(Intrinsic::Global).unwrap();
    heap.prevent_extensions(&READY, &mut budget, object)
        .unwrap();
    let global = EnvironmentId::GLOBAL;
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: global,
    };
    let ordinary = prologue(Goal::Script, &[(b'y', D::Let), (b'x', D::GlobalFunction)]);
    assert_eq!(
        run(b.instantiate(&ordinary, Target(0))),
        Ok(Err(ErrorKind::Type))
    );
    assert_eq!(b.env.own(b.host, b.budget, global, y), Ok(None));
    let legacy = prologue(Goal::Script, &[(b'y', D::Let), (b'x', D::LegacyVar)]);
    assert_eq!(run(b.instantiate(&legacy, Target(0))), Ok(Ok(Target(2))));
    b.initialize(y, Value::Boolean(false)).unwrap();
    let blocked = prologue(Goal::Script, &[(b'y', D::LegacyVar)]);
    run(b.instantiate(&blocked, Target(0))).unwrap().unwrap();
    for name in [x, y] {
        assert_eq!(b.block_function_target(global, name), Ok(None));
    }
    assert_eq!(
        b.load(x, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        b.load(y, false).unwrap(),
        Access::Value(Value::Boolean(false))
    );
}

/// Replacement of a configurable accessor is delayed until every name
/// has been approved. A later failure changes neither value nor attributes.
#[test]
fn replace_existing_global_after_all_checks() {
    use jillclimb_bytecode::{Declaration as D, Target};
    for eval in [false, true] {
        let (mut heap, mut env, mut budget) = global();
        let name = heap.intern_str(&READY, &mut budget, "x").unwrap();
        let key = PropertyKey::String(name);
        let object = heap.intrinsic(Intrinsic::Global).unwrap();
        let initial = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: None,
                set: None,
            },
        };
        assert!(
            heap.define(&READY, &mut budget, object, key, initial.into())
                .unwrap()
        );
        heap.prevent_extensions(&READY, &mut budget, object)
            .unwrap();
        run(env.reserve(&READY, &mut budget, 1)).unwrap();
        let parent = EnvironmentId::GLOBAL;
        let scope = if eval {
            env.nest_checked(&READY, &mut budget, parent).unwrap()
        } else {
            parent
        };
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope,
        };
        let names = [(b'x', D::GlobalFunction), (b'y', D::Var)];
        for n in [2, 1] {
            let goal = if eval { Goal::Eval } else { Goal::Script };
            let script = prologue(goal, &names[..n]);
            let result = if eval {
                run(b.instantiate_eval(&script, parent))
            } else {
                run(b.instantiate(&script, Target(0)))
            }
            .unwrap();
            let actual = b.heap.own(b.host, b.budget, object, key).unwrap().unwrap();
            if n == 2 {
                assert_eq!(result, Err(ErrorKind::Type));
                assert!(actual.configurable && !actual.enumerable);
                assert!(matches!(
                    actual.kind,
                    Kind::Accessor {
                        get: None,
                        set: None
                    }
                ));
            } else {
                assert_eq!(result, Ok(Target(1)));
                assert_eq!(actual.configurable, eval);
                assert!(actual.enumerable);
                assert!(matches!(
                    actual.kind,
                    Kind::Data {
                        value: Value::Undefined,
                        writable: true
                    }
                ));
            }
        }
    }
}

/// A block function named arguments can target an empty variable
/// scope without overwriting the enclosing parameter environment.
#[test]
fn block_function_arguments_in_separate_body() {
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "arguments").unwrap();
    run(env.reserve(&READY, &mut budget, 3)).unwrap();
    let function = callee(&mut heap, &mut budget);
    let outer = env
        .nest_callee(
            &READY,
            &mut budget,
            EnvironmentId::GLOBAL,
            function,
            Value::Null,
            None,
        )
        .unwrap();
    let original = env
        .create(&READY, &mut budget, outer, name, BindingKind::Mutable)
        .unwrap();
    env.initialize(&READY, &mut budget, original, Value::Null)
        .unwrap();
    let body = env.nest_checked(&READY, &mut budget, outer).unwrap();
    let mut b = Bindings {
        host: &READY,
        heap: &mut heap,
        env: &mut env,
        budget: &mut budget,
        scope: body,
    };
    let updated = Value::Boolean(true);
    let target = b.block_function_target(outer, name).unwrap().unwrap();
    run(b.put_resolved(target, updated, false)).unwrap();
    assert_eq!(b.load(name, false).unwrap(), Access::Value(updated));
    assert!(b.delete(name).unwrap());
    assert_eq!(b.load(name, false).unwrap(), Access::Value(Value::Null));
}

fn named_body(copy: bool) -> Program<Vec<u8>> {
    use jillclimb_bytecode::{Declaration as D, Function, FunctionKind, Sections, Target};

    let name = ConstantId(0);
    let ret = Instruction::Return { src: Register(0) };
    let kind = if copy { D::BodyVarCopy } else { D::Var };
    let instructions = [
        Instruction::EnterScope,
        Instruction::Declare {
            name,
            kind: D::FunctionName,
        },
        Instruction::LeaveScope,
        ret,
        Instruction::EnterBody {
            parameter_expressions: copy,
        },
        Instruction::Declare {
            name: ConstantId(1),
            kind,
        },
        Instruction::Declare { name, kind },
        ret,
    ];
    let mut memory = Budget::new(&Policy::default());
    let (mut code, mut guard) = run(Builder::with_sections(
        &READY,
        &mut memory,
        "",
        CompileOptions::default(),
        Layout {
            registers: 1,
            constants: 2,
            instructions: 8,
        },
        Sections {
            functions: 1,
            text_units: 2,
            ..Sections::default()
        },
    ))
    .unwrap();
    for (start, unit) in [(0, b'x'), (1, b'y')] {
        code.unit(u16::from(unit)).unwrap();
        code.constant(Constant::String(Text { start, len: 1 }))
            .unwrap();
    }
    code.function(Function {
        kind: FunctionKind::Normal,
        strict: true,
        entry: Target(4),
        registers: 1,
        length: u32::from(!copy),
        name: Some(name),
        source_start: 0,
        source_end: 0,
    })
    .unwrap();
    for op in instructions {
        code.emit(op).unwrap();
    }

    run(code.finish(&READY, &mut guard)).unwrap()
}

/// A body with parameter expressions copies an overlapping parameter.
/// A failed copy cannot publish earlier variables or change the function's name.
#[test]
fn body_variables_preserve_their_parameter_and_name_scopes() {
    use jillclimb_bytecode::Target;

    for copy in [false, true] {
        let program = named_body(copy);
        let (mut heap, mut env, mut budget) = global();
        let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
        let y = heap.intern_str(&READY, &mut budget, "y").unwrap();
        run(env.reserve(&READY, &mut budget, 7)).unwrap();
        let named = env
            .nest_checked(&READY, &mut budget, EnvironmentId::GLOBAL)
            .unwrap();
        let function = callee(&mut heap, &mut budget);
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: EnvironmentId::GLOBAL,
        };
        if copy {
            assert_eq!(
                run(b.instantiate(&program, Target(5))),
                Err(Fault::InvalidState)
            );
            assert_eq!(b.load(y, false), Ok(Access::Error(ErrorKind::Reference)));
        }
        b.scope = named;
        assert_eq!(run(b.instantiate(&program, Target(1))), Ok(Ok(Target(2))));
        b.initialize(x, Value::Object(function)).unwrap();
        assert_eq!(
            run(b.instantiate(&program, Target(1))),
            Ok(Err(ErrorKind::Syntax))
        );
        assert_eq!(
            run(b.store(x, Value::Null, false)),
            Ok(Access::Value(Value::Null))
        );
        let write = run(b.store(x, Value::Null, true)).unwrap();
        assert_type_error(b.heap, write);

        let params = b
            .env
            .nest_callee(b.host, b.budget, named, function, Value::Undefined, None)
            .unwrap();
        let param = b
            .env
            .create(b.host, b.budget, params, x, BindingKind::Mutable)
            .unwrap();
        b.scope = params;
        if copy {
            b.scope = b.env.nest_checked(b.host, b.budget, params).unwrap();
            assert_eq!(
                run(b.instantiate(&program, Target(5))),
                Err(Fault::InvalidState)
            );
            assert_eq!(b.env.own(b.host, b.budget, b.scope, y), Ok(None));
            assert_eq!(b.env.own(b.host, b.budget, b.scope, x), Ok(None));
        }
        let original = Value::Boolean(true);
        b.env.initialize(b.host, b.budget, param, original).unwrap();
        assert_eq!(run(b.instantiate(&program, Target(5))), Ok(Ok(Target(7))));
        assert_eq!(b.load(y, false), Ok(Access::Value(Value::Undefined)));
        assert_eq!(b.load(x, false), Ok(Access::Value(original)));
        assert_eq!(
            run(b.store(x, Value::Null, true)),
            Ok(Access::Value(Value::Null))
        );
        assert_eq!(b.load(x, false), Ok(Access::Value(Value::Null)));
        assert_eq!(
            b.env.get(param),
            Ok(Some(if copy { original } else { Value::Null }))
        );
        b.scope = named;
        assert_eq!(b.load(x, false), Ok(Access::Value(Value::Object(function))));
    }
}

/// An initially missing strict reference remains an error after a
/// right-hand side creates the name. A sloppy assignment sets the object.
#[test]
fn unresolved_reference_retains_its_base() {
    use jillclimb_lexical::Candidate;
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "m").unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: EnvironmentId::GLOBAL,
    };
    let Candidate::Done(r) = b.resolve_from(b.scope, name).unwrap() else {
        panic!()
    };
    assert_eq!(r.name(), name);
    assert_eq!(r.target(), None);
    run(b.store(name, Value::Number(4.0), false)).unwrap();
    let saved = b.reference(r.name(), None).unwrap();
    assert_eq!(b.delete_resolved(saved), Ok(true));
    assert_eq!(
        run(b.put_resolved(saved, Value::Number(2.0), true)).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        b.load(name, true).unwrap(),
        Access::Value(Value::Number(4.0))
    );
    assert_eq!(
        b.get_resolved(saved, true, false).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    assert_eq!(
        b.get_resolved(saved, true, true).unwrap(),
        Access::Value(Value::Undefined)
    );
    run(b.instantiate(
        &prologue(
            Goal::Script,
            &[(b'm', jillclimb_bytecode::Declaration::Let)],
        ),
        jillclimb_bytecode::Target(0),
    ))
    .unwrap()
    .unwrap();
    b.initialize(name, Value::Null).unwrap();
    run(b.put_resolved(saved, Value::Number(2.0), false)).unwrap();
    assert_eq!(b.load(name, false).unwrap(), Access::Value(Value::Null));
    let object = b.heap.intrinsic(Intrinsic::Global).unwrap();
    assert!(matches!(
        b.heap
            .own(b.host, b.budget, object, PropertyKey::String(name))
            .unwrap()
            .unwrap()
            .kind,
        Kind::Data {
            value: Value::Number(2.0),
            ..
        }
    ));
}

/// Introducing a local variable preserves an earlier outer reference.
/// Deleting the local allows only a sloppy write to recreate that binding.
#[test]
fn reference_survives_nested_declarations() {
    use jillclimb_lexical::Candidate;
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "x").unwrap();
    run(env.reserve(&READY, &mut budget, 6)).unwrap();
    let parent = env
        .nest_checked(&READY, &mut budget, EnvironmentId::GLOBAL)
        .unwrap();
    let sibling = env.nest_checked(&READY, &mut budget, parent).unwrap();
    let child = env.nest_checked(&READY, &mut budget, parent).unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: child,
    };
    let value = Value::Boolean(true);
    run(b.store(name, Value::Null, false)).unwrap();
    let Candidate::Done(outer) = b.resolve_from(child, name).unwrap() else {
        panic!()
    };
    assert_eq!(outer.target(), Some(EnvironmentId::GLOBAL));
    for id in [parent.index(), sibling.index(), u32::MAX] {
        assert_eq!(b.reference(name, Some(id)), Err(Fault::InvalidState));
    }
    assert_eq!(b.resolve_from(sibling, name), Err(Fault::InvalidState));
    let bad = jillclimb_value::StringId::new(100_000);
    assert_eq!(b.reference(bad, None), Err(Fault::InvalidState));
    let mut decl = b.env.declarations(parent).unwrap();
    decl.create(
        b.host,
        b.budget,
        name,
        BindingKind::EvalVar,
        Some(Value::Null),
    )
    .unwrap()
    .unwrap();
    decl.commit(b.host, b.budget).unwrap();
    run(b.put_resolved(outer, value, false)).unwrap();
    assert_eq!(b.load(name, false).unwrap(), Access::Value(Value::Null));
    let Candidate::Done(inner) = b.resolve_from(child, name).unwrap() else {
        panic!()
    };
    assert_eq!(inner.target(), Some(parent));
    assert!(b.delete_resolved(inner).unwrap());
    assert_eq!(b.delete_resolved(inner), Ok(true));
    assert_eq!(b.load(name, false).unwrap(), Access::Value(value));
    let stale = b.reference(name, Some(parent.index())).unwrap();
    assert_eq!(
        run(b.put_resolved(stale, Value::Null, true)).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    run(b.put_resolved(stale, Value::Null, false)).unwrap();
    assert_eq!(b.load(name, false).unwrap(), Access::Value(Value::Null));
    assert_eq!(
        b.get_resolved(outer, false, false).unwrap(),
        Access::Value(value)
    );
}

/// An object environment supplies a receiver. Blocked names resume in
/// the outer scope, and a selected property is rechecked after deletion.
#[test]
fn with_candidate_and_fallback() {
    use jillclimb_lexical::Candidate;
    let (mut heap, mut env, mut budget) = global();
    let name = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let object = heap
        .create_object(&READY, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(name);
    assert!(
        heap.define(
            &READY,
            &mut budget,
            object,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    run(env.reserve(&READY, &mut budget, 2)).unwrap();
    let parent = EnvironmentId::GLOBAL;
    let with = env.nest_with(&READY, &mut budget, parent, object).unwrap();
    let child = env.nest_checked(&READY, &mut budget, with).unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: parent,
    };
    run(b.store(name, Value::Number(8.0), false)).unwrap();
    b.scope = child;
    // These operations must defer the unscopables lookup to the VM.
    assert_eq!(b.load(name, true), Err(Fault::Unsupported));
    assert_eq!(
        run(b.store(name, Value::Undefined, false)),
        Err(Fault::Unsupported)
    );
    assert_eq!(b.delete(name), Err(Fault::Unsupported));
    let Candidate::With(r, o) = b.resolve_from(child, name).unwrap() else {
        panic!()
    };
    assert_eq!(o, object);
    assert_eq!(b.with_base(r), Ok(Value::Object(object)));
    let Candidate::Done(outer) = b.resolve_from(parent, name).unwrap() else {
        panic!()
    };
    assert_eq!(b.with_base(outer), Ok(Value::Undefined));
    assert_eq!(
        b.get_resolved(outer, true, false),
        Ok(Access::Value(Value::Number(8.0)))
    );
    assert_eq!(
        b.get_resolved(r, true, false),
        Ok(Access::Value(Value::Null))
    );
    assert!(b.delete_resolved(r).unwrap());
    assert_eq!(
        b.get_resolved(r, true, true),
        Ok(Access::Error(ErrorKind::Reference))
    );
    assert_eq!(
        b.get_resolved(r, false, false),
        Ok(Access::Value(Value::Undefined))
    );
    assert_eq!(b.resolve_from(child, name).unwrap(), Candidate::Done(outer));
    let stale = b.reference(name, Some(with.index())).unwrap();
    assert_eq!(
        run(b.put_resolved(stale, Value::Null, true)).unwrap(),
        Access::Error(ErrorKind::Reference)
    );
    run(b.put_resolved(stale, Value::Null, false)).unwrap();
    assert_eq!(
        b.resolve_from(child, name).unwrap(),
        Candidate::With(r, object)
    );
}

/// Global declarations and inherited with-properties keep their accessors.
/// Deferred calls use the binding object even when it inherits the property.
#[test]
fn lexical_accessors_keep_the_original_receiver() {
    use jillclimb_bytecode::{Declaration, Target};
    use jillclimb_lexical::Candidate;

    let (mut heap, mut env, mut budget) = global();
    let getter = callee(&mut heap, &mut budget);
    let setter = callee(&mut heap, &mut budget);
    let object = heap.intrinsic(Intrinsic::Global).unwrap();
    let child = heap
        .create_object(&READY, &mut budget, ObjectKind::Ordinary, Some(object))
        .unwrap();
    let name = heap.intern_str(&READY, &mut budget, "x").unwrap();
    let key = PropertyKey::String(name);
    let descriptor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(getter),
            set: Some(setter),
        },
    };
    assert!(
        heap.define(&READY, &mut budget, object, key, descriptor.into())
            .unwrap()
    );
    heap.prevent_extensions(&READY, &mut budget, object)
        .unwrap();
    run(env.reserve(&READY, &mut budget, 1)).unwrap();
    let root = EnvironmentId::GLOBAL;
    let nested = env.nest_with(&READY, &mut budget, root, child).unwrap();
    let mut b = Bindings {
        host: &READY,
        budget: &mut budget,
        heap: &mut heap,
        env: &mut env,
        scope: root,
    };
    let code = prologue(Goal::Script, &[(b'x', Declaration::LegacyVar)]);
    assert_eq!(run(b.instantiate(&code, Target(0))), Ok(Ok(Target(1))));
    let get = |receiver| {
        Ok(Access::Call {
            function: getter,
            receiver,
        })
    };
    let set = |receiver| {
        Ok(Access::Call {
            function: setter,
            receiver,
        })
    };
    assert_eq!(b.load(name, false), get(object));
    let target = b.block_function_target(root, name).unwrap().unwrap();
    assert_eq!(
        run(b.put_resolved(target, Value::Object(getter), false)),
        set(object)
    );

    b.scope = nested;
    let Candidate::With(r, receiver) = b.resolve_from(nested, name).unwrap() else {
        panic!("inherited accessor must participate in with lookup")
    };
    assert_eq!(receiver, child);
    assert_eq!(b.get_resolved(r, true, false), get(child));
    assert_eq!(run(b.put_resolved(r, Value::Null, true)), set(child));
    assert!(b.heap.own(b.host, b.budget, child, key).unwrap().is_none());
    assert_eq!(b.delete_resolved(r), Ok(true));
    assert_eq!(b.get_resolved(r, true, false), get(child));
    assert!(b.heap.delete(b.host, b.budget, object, key).unwrap());
    assert_eq!(
        b.get_resolved(r, true, false),
        Ok(Access::Error(ErrorKind::Reference))
    );
    assert_eq!(
        run(b.put_resolved(r, Value::Null, true)),
        Ok(Access::Error(ErrorKind::Reference))
    );
    assert_eq!(b.delete(name), Ok(true));
}

/// Exhaustion must leave lexical variables and global properties untouched.
/// Measure each operation, then exercise every budget from empty to just enough.
#[test]
fn publication_obeys_every_remaining_fuel_boundary() {
    use jillclimb_bytecode::{Declaration as D, Target};
    use jillclimb_lexical::Candidate;
    use jillclimb_policy::{Limit, Resource};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Change {
        Declarations,
        Property,
        DeletedLocal,
    }
    let root = EnvironmentId::GLOBAL;
    let code = prologue(Goal::Script, &[(b'x', D::Let), (b'f', D::GlobalFunction)]);
    let attempt = |limits: &Policy, change: Change, exhausted: bool| {
        let (mut heap, mut env, mut budget) = global_with(limits);
        let x = heap.intern_str(&READY, &mut budget, "x").unwrap();
        let f = heap.intern_str(&READY, &mut budget, "f").unwrap();
        let object = heap.intrinsic(Intrinsic::Global).unwrap();
        let function = PropertyKey::String(f);
        let original = Descriptor::data(Value::Boolean(false));
        assert!(
            heap.define(&READY, &mut budget, object, function, original.into())
                .unwrap()
        );
        run(env.reserve(&READY, &mut budget, 3)).unwrap();
        let child = env.nest_checked(&READY, &mut budget, root).unwrap();
        let mut decl = env.declarations(child).unwrap();
        decl.create(
            &READY,
            &mut budget,
            x,
            BindingKind::EvalVar,
            Some(Value::Null),
        )
        .unwrap()
        .unwrap();
        decl.commit(&READY, &mut budget).unwrap();
        let mut b = Bindings {
            host: &READY,
            budget: &mut budget,
            heap: &mut heap,
            env: &mut env,
            scope: child,
        };
        let Candidate::Done(local) = b.resolve_from(child, x).unwrap() else {
            panic!()
        };
        assert_eq!(local.target(), Some(child));
        assert_eq!(b.delete_resolved(local), Ok(true));
        let Candidate::Done(missing) = b.resolve_from(child, x).unwrap() else {
            panic!()
        };
        assert_eq!(missing.target(), None);

        let slots = b.heap.slot_count().unwrap();
        let bytes = b.budget.used(Resource::MemoryBytes);
        let start = b.budget.used(Resource::Fuel);
        let value = Value::Number(2.0);
        let result = match change {
            Change::Declarations => {
                b.scope = root;
                run(b.instantiate(&code, Target(0))).map(|end| assert_eq!(end, Ok(Target(2))))
            }
            Change::DeletedLocal | Change::Property => {
                let target = if change == Change::Property {
                    missing
                } else {
                    local
                };
                run(b.put_resolved(target, value, false))
                    .map(|v| assert_eq!(v, Access::Value(value)))
            }
        };
        let end = b.budget.used(Resource::Fuel);
        if exhausted {
            assert_eq!(
                result,
                Err(Fault::Exhausted(Resource::Fuel)),
                "{change:?} {:?}",
                limits.limit(Resource::Fuel)
            );
            assert_eq!(b.budget.check(b.host), result);
            assert_eq!(b.heap.slot_count(), Ok(slots));
        } else {
            assert_eq!(result, Ok(()));
        }
        assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);

        // Use a separate, bounded meter only to inspect storage.
        // Never replace or resume the original meter after exhaustion.
        let mut audit = Budget::new(&Policy::default());
        let declared = !exhausted && change == Change::Declarations;
        let lexical = b.env.own(b.host, &mut audit, root, x).unwrap();
        assert_eq!(lexical.is_some(), declared);
        if let Some(id) = lexical {
            assert_eq!(b.env.get(id), Ok(None));
        }
        let item = b
            .heap
            .own(b.host, &mut audit, object, function)
            .unwrap()
            .unwrap();
        assert_eq!(item.configurable, !declared);
        assert!(item.enumerable);
        let expected = if declared {
            Value::Undefined
        } else {
            Value::Boolean(false)
        };
        assert!(matches!(item.kind, Kind::Data { value, writable: true } if value == expected));

        let local = b.env.own(b.host, &mut audit, child, x).unwrap();
        assert_eq!(
            local.is_some(),
            !exhausted && change == Change::DeletedLocal
        );
        if let Some(id) = local {
            assert_eq!(b.env.get(id), Ok(Some(value)));
            assert_eq!(b.env.binding_kind(id), Ok(BindingKind::EvalVar));
        }
        let property = b
            .heap
            .own(b.host, &mut audit, object, PropertyKey::String(x))
            .unwrap();
        assert_eq!(property.is_some(), !exhausted && change == Change::Property);
        if let Some(p) = property {
            assert!(p.configurable && p.enumerable);
            assert!(
                matches!(p.kind, Kind::Data { value: written, writable: true } if written == value)
            );
        }
        (start, end)
    };

    for preset in [Policy::default(), Policy::permissive()] {
        for change in [Change::Declarations, Change::Property, Change::DeletedLocal] {
            let (start, end) = attempt(&preset, change, false);
            assert!(end > start);
            for limit in start..=end {
                let mut limits = preset.clone();
                limits.set(Resource::Fuel, Limit::Finite(limit));
                let (spent, final_spent) = attempt(&limits, change, limit < end);
                assert_eq!(spent, start);
                assert!((spent..=limit).contains(&final_spent));
                if limit == end {
                    assert_eq!(final_spent, end);
                }
            }
        }
    }
}
