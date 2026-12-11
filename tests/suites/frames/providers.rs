//! Assemble a guest stack and an interpreter from independent providers.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use jillclimb_frames::{Arguments, FrameStack, Stack};
use jillclimb_host::{Local, implement_storage, storage};
use jillclimb_interpreter::{
    Activation, Budget, Cancellation, CompileOptions, ExecutionError, ExtensionHost, Fault, Frame,
    FrameHost, Host, Limit, ObjectId, Policy, Realm, RegisterAccess, Resource, SnapshotError,
    StackHost, SuspensionAccess, SuspensionHost, SuspensionSlot, Value, compile,
};
use jillclimb_register_provider::{Failure, Registers};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_suspension::{ParkedFrames, Saved};

macro_rules! remaining_storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, n: usize) -> Result<Self::$buffer, Self::Error> {
            Ok(storage(n)?)
        }
    };
}

const NONE: Arguments<'static> = Arguments::Values(&[]);

#[derive(Default)]
struct Callers {
    accesses: AtomicUsize,
    denied: AtomicBool,
}

impl<C: Copy + Send> FrameHost<C> for Callers {
    type Frames = Vec<Frame<C>>;
    type Error = TryReserveError;

    async fn frames(&self, n: usize) -> Result<Self::Frames, Self::Error> {
        if self.denied.load(Relaxed) {
            // Deterministic length overflow, before any allocation.
            return Err(Vec::<u64>::new().try_reserve(usize::MAX).unwrap_err());
        }
        storage(n)
    }
}

#[derive(Default)]
struct Window {
    accesses: AtomicUsize,
    storage: Registers,
}

impl Cancellation for Window {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl RegisterAccess for Window {
    type StackError = Failure;
    type Values = Registers;

    fn register_provider(&self) -> &Registers {
        self.accesses.fetch_add(1, Relaxed);
        &self.storage
    }
}

struct Signal(bool);

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct Providers {
    callers: Callers,
    registers: Window,
}

impl Cancellation for Providers {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl RegisterAccess for Providers {
    type StackError = Failure;
    type Values = Registers;
    fn register_provider(&self) -> &Registers {
        self.registers.register_provider()
    }
}

impl<C: Copy + Send> StackHost<C> for Providers {
    type Callers = Callers;
    fn frame_provider(&self) -> &Callers {
        self.callers.accesses.fetch_add(1, Relaxed);
        &self.callers
    }
}

#[derive(Default)]
struct Tables {
    accesses: AtomicUsize,
    denied: AtomicBool,
}

impl<C: Send, V: Send> SuspensionHost<C, V> for Tables {
    type Suspensions = Vec<SuspensionSlot<C, V>>;
    type Error = TryReserveError;

    async fn suspensions(&self, n: usize) -> Result<Self::Suspensions, Self::Error> {
        if self.denied.load(Relaxed) {
            return Err(Vec::<u64>::new().try_reserve(usize::MAX).unwrap_err());
        }
        storage(n)
    }
}

struct Parking<'a> {
    registers: &'a Window,
    tables: &'a Tables,
}

impl Cancellation for Parking<'_> {
    fn is_cancelled(&self) -> bool {
        self.registers.is_cancelled()
    }
}

impl RegisterAccess for Parking<'_> {
    type StackError = Failure;
    type Values = Registers;

    fn register_provider(&self) -> &Registers {
        self.registers.register_provider()
    }
}

impl<C: Send> SuspensionAccess<C> for Parking<'_> {
    type Parked = Tables;

    fn suspension_provider(&self) -> &Tables {
        self.tables.accesses.fetch_add(1, Relaxed);
        self.tables
    }
}

#[derive(Default)]
struct Services {
    stack: Providers,
    tables: Tables,
    max_depth: Option<usize>,
}

impl Host for Services {
    type Error = Failure;

    fn cancelled(&self) -> bool {
        self.stack.is_cancelled()
    }
}

impl RegisterAccess for Services {
    type StackError = Failure;
    type Values = Registers;
    fn register_provider(&self) -> &Registers {
        self.stack.register_provider()
    }
}

impl<C: Copy + Send> StackHost<C> for Services {
    type Callers = Callers;
    fn frame_provider(&self) -> &Callers {
        StackHost::<C>::frame_provider(&self.stack)
    }

    fn call_limit(&self) -> Option<jillclimb_interpreter::CallLimit> {
        self.max_depth
            .map(|depth| jillclimb_interpreter::CallLimit {
                depth,
                prototype: None,
            })
    }
}

impl<C: Send> SuspensionAccess<C> for Services {
    type Parked = Tables;

    fn suspension_provider(&self) -> &Tables {
        self.tables.accesses.fetch_add(1, Relaxed);
        &self.tables
    }
}

impl ExtensionHost for Services {}
implement_storage!(Services => remaining_storage; stack = custom);

fn run<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    jillclimb_host::run(future)
}

/// A language-level limit rejects only calls that grow the stack.
/// The caller can catch the error, unwind, and make another call.
#[test]
fn language_call_limit() {
    let policy = Policy::default();
    let script = |src| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let nested = script(
        "function add(n) {return n ? 1 + add(n - 1) : 0;}\
                         try { add(8) } catch (e) { e instanceof RangeError && e.message === 'Call stack size limit exceeded' }",
    );
    let tail =
        script("'use strict'; function tail(n) {if (n) return tail(n - 1); return 42} tail(30)");
    for max_depth in [Some(0), Some(2), Some(usize::MAX), None] {
        let host = Services {
            max_depth,
            ..Services::default()
        };
        let realm = Realm::new(&host, &policy);
        let expected = if matches!(max_depth, Some(0 | 2)) {
            Value::Boolean(true)
        } else {
            Value::Number(8.0)
        };
        assert_eq!(run(realm.execute(&nested)).unwrap(), expected);
        if max_depth != Some(0) {
            assert_eq!(run(realm.execute(&tail)).unwrap(), Value::Number(42.0));
        }
    }
}

/// The standalone stack selects no provider before admission and preserves
/// its caller and all live charges if either storage request fails.
#[test]
fn isolated_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        let providers = Providers::default();
        let mut limited = policy.clone();
        limited.set(Resource::MemoryBytes, Limit::Finite(0));
        let mut budget = Budget::new(&limited);
        let mut stack = FrameStack::new(&mut budget);
        assert!(matches!(
            run(stack.push(&providers, 1, 1, NONE)),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        ));
        assert_eq!(providers.callers.accesses.load(Relaxed), 0);
        assert_eq!(providers.registers.accesses.load(Relaxed), 0);
        drop(stack);

        let mut budget = Budget::new(&policy);
        let mut stack = FrameStack::new(&mut budget);
        run(stack.push(&providers, 1, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Null;
        let bytes = stack.budget().used(Resource::MemoryBytes);
        for callers in [true, false] {
            providers.callers.denied.store(callers, Relaxed);
            providers.registers.storage.deny(!callers);
            let fault = run(stack.push(&providers, 2, 16, NONE)).unwrap_err();
            if callers {
                assert!(matches!(fault, Fault::Host(Failure::Storage(_))));
                assert!(
                    fault
                        .source()
                        .unwrap()
                        .source()
                        .unwrap()
                        .is::<TryReserveError>()
                );
            } else {
                assert!(matches!(fault, Fault::Host(Failure::RegistersDenied)));
            }
            assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
            assert_eq!(stack.budget().used(Resource::Frames), 1);

            assert!(matches!(stack.top().unwrap().registers[0], Value::Null));
        }
        providers.registers.storage.deny(false);
        run(stack.push(&providers, 2, 16, NONE)).unwrap();
        assert_eq!(stack.pop().unwrap(), 2);
        assert_eq!(stack.pop().unwrap(), 1);
        drop(stack);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
}

/// Real execution and generator suspension use the independent providers.
/// Reusing a compiled program does not mask or bypass provider refusals.
#[test]
fn composed_runtime() {
    let source = "function double(n){return n * 2} function* g(){yield double(20);return 2}
                  try { let it=g(); it.next().value + it.next().value } catch(e) { -1 }";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.stack.callers.denied.store(true, Relaxed);
        let first = Realm::new(&host, &policy);
        assert!(matches!(
            run(first.execute(&program)),
            Err(ExecutionError::Fault(Fault::Host(Failure::Storage(_))))
        ));
        drop(first);
        host.stack.callers.denied.store(false, Relaxed);
        host.stack.registers.storage.deny(true);
        let second = Realm::new(&host, &policy);
        assert!(matches!(
            run(second.execute(&program)),
            Err(ExecutionError::Fault(Fault::Host(Failure::RegistersDenied)))
        ));
        drop(second);
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Ok(Value::Number(42.0))
        ));
        assert!(host.stack.callers.accesses.load(Relaxed) > 0);
        assert!(host.stack.registers.accesses.load(Relaxed) > 0);
    }
}

/// The stack type depends on storage, cursor and error. Growing a window
/// and replacing a frame require only registers, and lookup only cancellation.
#[test]
fn window_operations_need_no_frame_provider() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let providers = &host.stack;
        let window = &providers.registers;
        let mut budget = Budget::new(&policy);
        let mut stack: Stack<'_, Providers, u32> = FrameStack::new(&mut budget);
        run(stack.push(providers, 1, 0, NONE)).unwrap();
        let selected: &mut Stack<'_, Services, u32> = &mut stack;
        run(selected.prepare(window, 1)).unwrap();
        selected.top().unwrap().registers[0] = Value::Boolean(true);
        run(selected.grow(window, 4)).unwrap();
        run(selected.replace(window, 2, 16, Arguments::Registers { first: 0, count: 1 })).unwrap();
        let view = selected.top().unwrap();
        assert_eq!(*view.context, 2);
        assert!(matches!(view.arguments, [Value::Boolean(true)]));
        assert!(
            view.registers
                .iter()
                .all(|register| matches!(register, Value::Undefined))
        );
        assert_eq!(providers.callers.accesses.load(Relaxed), 0);
        assert!(matches!(
            selected.nearest(&Signal(true), |_| true),
            Err(Fault::Cancelled)
        ));
        let earlier = window.accesses.load(Relaxed);
        assert!(matches!(
            run(selected.grow(window, 32)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(window.accesses.load(Relaxed), earlier);
        drop(stack);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
}

/// A selector without caller frames parks a live window. On refusal the
/// stack keeps its charge, and a selector without tables can resume it.
#[test]
fn park_and_resume_require_disjoint_services() {
    let owner = ObjectId::new(1);
    for policy in [Policy::default(), Policy::permissive()] {
        let running = Providers::default();
        let storage = Tables::default();
        let window = Window::default();
        let parking = Parking {
            registers: &window,
            tables: &storage,
        };
        let mut table = ParkedFrames::new();
        let image = Saved {
            owner,
            context: 3u32,
            arguments: &[Value::Null],
            registers: &[],
        };
        let mut limited = policy.clone();
        limited.set(Resource::MemoryBytes, Limit::Finite(0));
        let mut budget = Budget::new(&limited);
        assert!(matches!(
            run(table.restore(&parking, &mut budget, image)),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        ));
        assert_eq!(window.accesses.load(Relaxed), 0);
        assert_eq!(storage.accesses.load(Relaxed), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let mut budget = Budget::new(&policy);
        let mut stack = FrameStack::new(&mut budget);
        run(stack.push(&running, 1, 1, NONE)).unwrap();
        run(stack.push(&running, 2, 1, Arguments::Values(image.arguments))).unwrap();
        stack.top().unwrap().registers[0] = Value::Boolean(true);
        let bytes = stack.budget().used(Resource::MemoryBytes);
        storage.denied.store(true, Relaxed);
        assert!(matches!(
            run(table.suspend(&parking, &mut stack, owner)),
            Err(Fault::Host(Failure::Storage(_)))
        ));
        assert_eq!(window.accesses.load(Relaxed), 1);
        assert_eq!(storage.accesses.load(Relaxed), 1);
        assert!(table.is_empty());
        assert_eq!(stack.budget().used(Resource::Frames), 2);

        assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
        assert_eq!(*stack.top().unwrap().context, 2);

        storage.denied.store(false, Relaxed);
        assert_eq!(run(table.suspend(&parking, &mut stack, owner)).unwrap(), 2);
        assert_eq!(*stack.top().unwrap().context, 1);
        let saved = table.entry(0).unwrap();
        assert_eq!(saved.owner, owner);
        assert_eq!(saved.arguments, image.arguments);
        assert_eq!(saved.registers, [Value::Boolean(true)]);
        run(table.resume(&running, &mut stack, owner)).unwrap();
        assert_eq!(stack.top().unwrap().registers, [Value::Boolean(true)]);
        assert_eq!(stack.pop().unwrap(), 2);
        assert_eq!(stack.pop().unwrap(), 1);
        drop(stack);
        run(table.restore(&parking, &mut budget, image)).unwrap();
        table.discard(&Signal(false), &mut budget, owner).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
}

/// Both codecs transfer two live generator windows to distinct providers.
/// Retry preserves object identity, effect order, and every budget counter.
#[test]
fn restore_parked_generators_with_new_providers() {
    let policy = Policy::default();
    let script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "let obj = { n: 0 };
         function* g(x){ let digit=yield x; x.n=x.n*10+digit; return x }
         let a=g(obj), b=g(obj);
         a.next().value===obj && b.next().value===obj",
    );
    let finish = script("b.next(4).value===obj && a.next(2).value===obj && obj.n===42");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            assert_eq!(run(original.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Frames), 2);

            let host = Services::default();
            host.tables.denied.store(true, Relaxed);
            assert!(matches!(
                run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut saved.input()
                )),
                Err(SnapshotError::Fault(Fault::Host(Failure::Storage(_))))
            ));
            assert_eq!(host.tables.accesses.load(Relaxed), 1);
            assert_eq!(host.stack.registers.accesses.load(Relaxed), 0);
            host.tables.denied.store(false, Relaxed);
            let resumed = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert_eq!(host.tables.accesses.load(Relaxed), 2);
            assert_eq!(host.stack.registers.accesses.load(Relaxed), 2);
            assert_eq!(host.stack.callers.accesses.load(Relaxed), 0);

            assert_eq!(
                run(original.execute(&finish)).unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(run(resumed.execute(&finish)).unwrap(), Value::Boolean(true));
            let mut left = Output::new(encoding);
            let before = original.snapshot(&mut left).unwrap();
            let mut right = Output::new(encoding);
            let after = resumed.snapshot(&mut right).unwrap();
            assert_eq!(right.bytes(), left.bytes());
            assert_eq!(after.budget().used(Resource::Frames), 0);
            for &resource in Resource::ALL {
                assert_eq!(
                    after.budget().used(resource),
                    before.budget().used(resource)
                );
            }
        }
    }
}

/// Repeated apply calls reuse a register window. At growth both buffers
/// and the borrowed script are charged. None of them remain charged at idle.
#[test]
fn forwarded_arguments_peak_and_release() {
    const WIDTH: usize = 128;
    let source = format!(
        "var points = [], i, text;
         for (i = 0; i < {WIDTH}; i++) points[i] = 0x1f680;
         try {{
             for (i = 0; i < 5; i++) text = String.fromCodePoint.apply(null, points);
         }} catch (error) {{ text = false; }}
         text;"
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let complete = |policy: &Policy| {
        let host = Services::default();
        let realm = Realm::new(&host, policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!("lost forwarded string");
        };
        realm
            .with_string(id, |units| {
                assert_eq!(units, [0xd83d, 0xde80].repeat(WIDTH));
            })
            .unwrap();
        assert_eq!(host.stack.callers.accesses.load(Relaxed), 1);
        assert_eq!(host.stack.registers.accesses.load(Relaxed), 2);
        let saved = realm.snapshot(&mut Output::new(Encoding::Varint)).unwrap();
        let spent = saved.budget();
        assert_eq!(spent.used(Resource::Frames), 0);

        (
            spent.used(Resource::MemoryBytes),
            spent.used(Resource::Fuel),
        )
    };
    let caller = usize::try_from(program.layout().registers).unwrap();
    let windows = (caller + caller + WIDTH) * size_of::<Value>();
    let transient = program.byte_len() + size_of::<Frame<Activation>>() + windows;
    for preset in [Policy::default(), Policy::permissive()] {
        let (idle, fuel) = complete(&preset);
        let peak = idle + transient;
        let mut exact = preset.clone();
        exact.set(Resource::MemoryBytes, Limit::Finite(peak));
        exact.set(Resource::Fuel, Limit::Finite(fuel));
        assert_eq!(complete(&exact), (idle, fuel));
        for (resource, limit, requests) in
            [(Resource::MemoryBytes, peak, 1), (Resource::Fuel, fuel, 2)]
        {
            let mut tight = preset.clone();
            tight.set(resource, Limit::Finite(limit - 1));
            let host = Services::default();
            let realm = Realm::new(&host, &tight);
            assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
            assert_eq!(host.stack.registers.accesses.load(Relaxed), requests);
        }
    }
}
