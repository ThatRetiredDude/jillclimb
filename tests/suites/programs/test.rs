#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;
use std::future::{Future, pending};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    Builder, CompileOptions, Constant, Declaration, Function, FunctionId, FunctionKind, Goal,
    ImageHost, Instruction, Layout, ModuleEntry, ModuleEntryId, Program, Register, Sections,
    Target, Text, VerificationHost,
};
use jillclimb_heap::{Heap, HeapHost, HeapSlot};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource, live};
use jillclimb_programs::{AdapterSource, CodeId, Pending, ProgramHost, ProgramSlot, Programs};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::{ObjectId, StringId, Value};

#[derive(Default)]
struct Storage {
    code: Mutex<Mode>,
    skip_code: AtomicUsize,
    slots: Mutex<Mode>,
    short_code: Arc<AtomicBool>,
    short_slots: Arc<AtomicBool>,
    stop_on_borrow: Arc<BorrowStop>,
    cancel_after: Mutex<Option<usize>>,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        if self.stop_on_borrow.cancelled.load(Relaxed) {
            return true;
        }
        let mut countdown = self.cancel_after.lock().unwrap();
        if let Some(left) = *countdown {
            *countdown = Some(left.saturating_sub(1));
            left == 0
        } else {
            false
        }
    }
}

impl jillclimb_bytecode::PatternHost for Storage {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        Mode::Success.allocate(count).await
    }
}

impl ImageHost for Storage {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = View<u8>;
    async fn bytecode_buffer(&self, size: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        let mode = if self
            .skip_code
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            Mode::Success
        } else {
            *self.code.lock().unwrap()
        };
        Ok(View(
            mode.allocate(size).await?,
            Arc::clone(&self.short_code),
            None,
        ))
    }
}

impl VerificationHost for Storage {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        Mode::Success.allocate(count).await
    }
}

impl HeapHost for Storage {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        let mode = *self.slots.lock().unwrap();
        mode.allocate(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Mode::Success.allocate(count).await
    }
}

impl ProgramHost for Storage {
    type ProgramBuffer = View<ProgramSlot<View<u8>>>;

    async fn program_buffer(&self, size: usize) -> Result<Self::ProgramBuffer, Self::Error> {
        let mode = *self.slots.lock().unwrap();
        Ok(View(
            mode.allocate(size).await?,
            Arc::clone(&self.short_slots),
            Some(Arc::clone(&self.stop_on_borrow)),
        ))
    }
}

struct View<T>(Vec<T>, Arc<AtomicBool>, Option<Arc<BorrowStop>>);

impl<T> View<T> {
    fn len(&self) -> usize {
        self.0
            .len()
            .saturating_sub(usize::from(self.1.load(Relaxed)))
    }
}

impl<T> AsRef<[T]> for View<T> {
    fn as_ref(&self) -> &[T] {
        if let Some(stop) = &self.2
            && stop
                .cancel_read
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                == Ok(1)
        {
            stop.cancelled.store(true, Relaxed);
        }
        &self.0[..self.len()]
    }
}

impl AsMut<[u8]> for View<u8> {
    fn as_mut(&mut self) -> &mut [u8] {
        let len = self.len();
        &mut self.0[..len]
    }
}

type Row = ProgramSlot<View<u8>>;

impl AsMut<[Row]> for View<Row> {
    fn as_mut(&mut self) -> &mut [Row] {
        if let Some(stop) = &self.2
            && stop.cancelled.load(Relaxed)
            && stop.clear_on_write.swap(false, Relaxed)
        {
            stop.cancelled.store(false, Relaxed);
        }
        if let Some(stop) = &self.2
            && stop.exchange.swap(false, Relaxed)
        {
            std::mem::swap(self.0.last_mut().unwrap(), &mut *stop.saved.lock().unwrap());
        }
        if self
            .2
            .as_ref()
            .is_some_and(|stop| stop.swap.swap(false, Relaxed))
        {
            self.0.swap(0, 1);
        }
        if let Some(stop) = &self.2
            && stop.armed.load(Relaxed)
        {
            stop.cancelled.store(true, Relaxed);
        }
        let len = self.len();
        &mut self.0[..len]
    }
}

impl<T> Drop for View<T> {
    fn drop(&mut self) {
        if let Some(stop) = &self.2
            && stop.cancel_drop.swap(false, Relaxed)
        {
            stop.cancelled.store(true, Relaxed);
        }
        assert!(
            !self
                .2
                .as_ref()
                .is_some_and(|stop| stop.panic_drop.swap(false, Relaxed)),
            "failed program retirement"
        );
    }
}

#[derive(Default)]
struct BorrowStop {
    cancel_read: AtomicUsize,
    clear_on_write: AtomicBool,
    panic_drop: AtomicBool,
    cancel_drop: AtomicBool,
    exchange: AtomicBool,
    saved: Mutex<Row>,
    swap: AtomicBool,
    armed: AtomicBool,
    cancelled: AtomicBool,
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Success,
    Refuse,
    Short,
    Long,
    Pending,
}

impl Mode {
    async fn allocate<T>(self, size: usize) -> Result<Vec<T>, TryReserveError>
    where
        T: Default,
    {
        let count = match self {
            Self::Success | Self::Pending => size,
            Self::Short => size - 1,
            Self::Long => size + 1,
            Self::Refuse => {
                return Err(Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err());
            }
        };
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(count)?;
        buffer.resize_with(count, T::default);
        if matches!(self, Self::Pending) {
            pending::<()>().await;
        }
        Ok(buffer)
    }
}

#[derive(Default)]
struct Stream(Vec<Atom>);

impl Writer for Stream {
    type Error = TryReserveError;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.0.try_reserve(1)?;
        self.0.push(atom);
        Ok(())
    }
}

struct Input<'a>(std::slice::Iter<'a, Atom>);

impl Reader for Input<'_> {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.next().copied())
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("unexpected suspension"),
    }
}

fn code() -> Program<View<u8>> {
    code_with_goal(Goal::Script)
}

fn code_with_goal(goal: Goal) -> Program<View<u8>> {
    code_with_source(goal, include_str!("cases/code_with_goal_source.raw.js"))
}

fn code_with_source(goal: Goal, source: &str) -> Program<View<u8>> {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 2,
    };
    let sections = Sections {
        functions: 1,
        ..Sections::default()
    };
    let (mut builder, mut memory) = ready(Builder::with_sections(
        &host,
        &mut budget,
        source,
        CompileOptions {
            goal,
            ..CompileOptions::default()
        },
        layout,
        sections,
    ))
    .unwrap();
    builder
        .function(Function {
            kind: FunctionKind::Arrow,
            strict: false,
            entry: Target(1),
            registers: 1,
            length: 0,
            name: None,
            source_start: 0,
            source_end: 6,
        })
        .unwrap();
    for _ in 0..2 {
        builder
            .emit(Instruction::Return { src: Register(0) })
            .unwrap();
    }
    ready(builder.finish(&host, &mut memory)).unwrap()
}

/// IDs and function references survive slot moves and caller buffer destruction.
/// Spare slots are never visible through a raw ID.
#[test]
fn lifetimes() {
    let host = Storage::default();
    let program = code();
    let mut programs = Programs::new();
    let mut budget = Budget::new(&Policy::default());
    let size = program.byte_len();
    for id in 0..7 {
        assert_eq!(
            ready(programs.retain(&host, &mut budget, &program)).unwrap(),
            CodeId(id)
        );
    }
    drop(program);
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        7 * size + 8 * size_of::<ProgramSlot<View<u8>>>()
    );
    for id in 0..7 {
        assert_eq!(
            programs.borrowed(CodeId(id)).unwrap().source(),
            Some("()=>{}")
        );
        programs.function(CodeId(id), FunctionId(0)).unwrap();
        assert!(matches!(
            programs.function(CodeId(id), FunctionId(1)),
            Err(Fault::InvalidState)
        ));
    }
    assert!(matches!(
        programs.function(CodeId(7), FunctionId(0)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        programs.borrowed(CodeId(u32::MAX)),
        Err(Fault::InvalidState)
    ));
}

/// Abandoning allocation leaves the module vacant and its live charges
/// unchanged. Retrying creates one identity shared by subsequent reads.
#[test]
fn abandoned_import_meta() {
    let host = Storage::default();
    let mut programs = Programs::new();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let used = budget.used(Resource::MemoryBytes);
    *host.slots.lock().unwrap() = Mode::Pending;
    {
        let future = programs.import_meta(&host, &mut budget, &mut heap, id);
        assert!(
            pin!(future)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert_eq!(budget.used(Resource::MemoryBytes), used);
    *host.slots.lock().unwrap() = Mode::Success;
    // Abandonment must not bind this heap to a table with no published object.
    let registry = programs.registry(&budget).unwrap();
    assert!(matches!(
        heap.check_programs::<Infallible>(registry),
        Err(Fault::InvalidState)
    ));
    let object = ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap();
    heap.check_programs::<Infallible>(registry).unwrap();
    let used = budget.used(Resource::MemoryBytes);
    assert_eq!(
        ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap(),
        object
    );
    assert_eq!(budget.used(Resource::MemoryBytes), used);
}

/// Hiding one image byte or one spare slot invalidates the entire view.
/// A failed insertion preserves the existing IDs and live charges for retry.
#[test]
fn incomplete_retained_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut programs = Programs::new();
        let mut budget = Budget::new(&policy);
        let body = code();
        let module = module();
        for program in [&body, &module, &body] {
            ready(programs.retain(&host, &mut budget, program)).unwrap();
        }
        let used = budget.used(Resource::MemoryBytes);
        for short in [&host.short_code, &host.short_slots] {
            short.store(true, Relaxed);
            assert!(matches!(
                programs.source_of(CodeId(0)),
                Err(Fault::Capacity)
            ));
            assert!(matches!(
                programs.function(CodeId(0), FunctionId(0)),
                Err(Fault::Capacity)
            ));
            short.store(false, Relaxed);
            let meta = programs.function(CodeId(0), FunctionId(0)).unwrap();
            assert_eq!(meta.entry, Target(1));
        }
        host.short_slots.store(true, Relaxed);
        assert!(matches!(
            ready(programs.import_meta(&host, &mut budget, &mut Heap::new(), CodeId(1))),
            Err(Fault::Capacity)
        ));
        assert!(matches!(
            ready(programs.retain(&host, &mut budget, &module)),
            Err(Fault::Capacity)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), used);
        assert_eq!(budget.used(Resource::Modules), 1);
        host.short_slots.store(false, Relaxed);
        assert_eq!(
            ready(programs.retain(&host, &mut budget, &module)).unwrap(),
            CodeId(3)
        );
    }
}

/// Failure or suspension of either request must leave existing IDs and
/// storage charges intact. Dropping a suspended future allows safe retry.
#[test]
fn refused_growth() {
    let program = code();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut programs = Programs::new();
        let mut budget = Budget::new(&policy);
        ready(programs.retain(&host, &mut budget, &program)).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        for injection in [&host.code, &host.slots] {
            for mode in [Mode::Refuse, Mode::Short, Mode::Long, Mode::Pending] {
                *injection.lock().unwrap() = mode;
                {
                    let future = programs.retain(&host, &mut budget, &program);
                    let result = pin!(future).poll(&mut Context::from_waker(Waker::noop()));
                    match mode {
                        Mode::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                        Mode::Short | Mode::Long => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Mode::Pending => assert!(result.is_pending()),
                        Mode::Success => unreachable!(),
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                programs.function(CodeId(0), FunctionId(0)).unwrap();
                assert!(matches!(
                    programs.borrowed(CodeId(1)),
                    Err(Fault::InvalidState)
                ));
            }
            *injection.lock().unwrap() = Mode::Success;
        }
        assert_eq!(
            ready(programs.retain(&host, &mut budget, &program)).unwrap(),
            CodeId(1)
        );
    }
}

/// Cancelling at every poll, including between moves of owned slots, rolls
/// the table back without refunding completed work.
#[test]
fn cancel_during_move() {
    let program = code();
    for poll in 0..100 {
        let host = Storage::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut programs = Programs::new();
        for _ in 0..4 {
            ready(programs.retain(&host, &mut budget, &program)).unwrap();
        }
        let bytes = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);
        *host.cancel_after.lock().unwrap() = Some(poll);
        let result = ready(programs.retain(&host, &mut budget, &program));
        if result.is_ok() {
            return;
        }
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert!(budget.used(Resource::Fuel) >= fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        for id in 0..4 {
            programs.function(CodeId(id), FunctionId(0)).unwrap();
        }
        assert!(matches!(
            programs.borrowed(CodeId(4)),
            Err(Fault::InvalidState)
        ));
    }
    panic!("never reached the commit point");
}

/// Simultaneous old and new buffers count toward peak memory. Optional
/// spare capacity yields to an exact fit.
#[test]
fn peak() {
    let program = code();
    let host = Storage::default();
    let slot = size_of::<ProgramSlot<View<u8>>>();
    let peak = program.byte_len() * 3 + slot * 5;
    for limit in [peak - 1, peak] {
        let mut policy = Policy::permissive();
        policy.set(Resource::MemoryBytes, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut programs = Programs::new();
        for _ in 0..2 {
            ready(programs.retain(&host, &mut budget, &program)).unwrap();
        }
        let result = ready(programs.retain(&host, &mut budget, &program));
        if limit == peak {
            assert_eq!(result.unwrap(), CodeId(2));
            assert_eq!(budget.used(Resource::MemoryBytes), peak - 2 * slot);
        } else {
            assert!(matches!(
                result,
                Err(Fault::Exhausted(Resource::MemoryBytes))
            ));
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                2 * (program.byte_len() + slot)
            );
            assert!(matches!(
                programs.borrowed(CodeId(2)),
                Err(Fault::InvalidState)
            ));
        }
    }
}

/// Adopting owned code charges its bytes once and never requests another copy.
#[test]
fn owned_code() {
    let host = Storage::default();
    *host.code.lock().unwrap() = Mode::Refuse;
    let mut programs = Programs::new();
    let code = code();
    let size = code.byte_len();
    let mut budget = Budget::new(&Policy::default());
    let guard = budget.reserve(&host, live::MemoryBytes, size).unwrap();
    let id = ready(programs.adopt(&host, code.with_reservation(guard).unwrap())).unwrap();
    programs.function(id, FunctionId(0)).unwrap();
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        size + size_of::<ProgramSlot<View<u8>>>()
    );
}

/// An incorrect guard or a lower verification ceiling rejects the transfer
/// and releases the reservation before publishing any ID.
#[test]
fn refused_adoption() {
    let host = Storage::default();
    let mut programs = Programs::new();
    let mut policy = Policy::permissive();
    for size in [code().byte_len() - 1, code().byte_len() + 1] {
        let mut budget = Budget::new(&policy);
        let guard = budget.reserve(&host, live::MemoryBytes, size).unwrap();
        assert!(matches!(
            code().with_reservation(guard),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    policy.set(Resource::VerifyWork, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    let guard = budget
        .reserve(&host, live::MemoryBytes, code().byte_len())
        .unwrap();
    assert!(matches!(
        ready(programs.adopt(&host, code().with_reservation(guard).unwrap())),
        Err(Fault::Exhausted(Resource::VerifyWork))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert!(matches!(
        programs.borrowed(CodeId(0)),
        Err(Fault::InvalidState)
    ));
}

fn save(programs: &Programs<Storage>, budget: &Budget) -> (Vec<Atom>, Checkpoint) {
    let host = Storage::default();
    let mut stream = Stream::default();
    let mut encoder = Encoder::new(&host, &mut stream, budget, 7).unwrap();
    programs.write_snapshot(&mut encoder).unwrap();
    let checkpoint = encoder.finish().unwrap();
    (stream.0, checkpoint)
}

fn restore(
    host: &Storage,
    atoms: &[Atom],
    checkpoint: &Checkpoint,
    policy: &Policy,
) -> Result<(Programs<Storage>, OwnedBudget), SnapshotError<TryReserveError, Infallible>> {
    let mut input = Input(atoms.iter());
    let (mut decoder, mut budget) = Decoder::new(host, &mut input, checkpoint, policy, 7)?;
    let result = ready(Programs::read_snapshot(host, &mut budget, &mut decoder));
    if result.is_err() {
        assert_eq!(budget.used(Resource::Modules), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    let programs = result?;
    decoder.reconcile(&budget)?;
    decoder.finish()?;
    Ok((programs, budget))
}

fn module() -> Program<View<u8>> {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let source = format!(include_str!("cases/module_source.js.in"), " ".repeat(1021));
    let (mut builder, mut memory) = ready(Builder::with_sections(
        &host,
        &mut budget,
        &source,
        CompileOptions {
            goal: Goal::Module,
            strict: true,
        },
        Layout {
            registers: 1,
            constants: 1,
            instructions: 1,
        },
        Sections {
            functions: 0,
            text_units: 1,
            module_entries: 2,
        },
    ))
    .unwrap();
    builder.unit(u16::from(b'x')).unwrap();
    let name = builder
        .constant(Constant::String(Text { start: 0, len: 1 }))
        .unwrap();
    builder
        .module_entry(ModuleEntry::Binding {
            name,
            kind: Declaration::Var,
        })
        .unwrap();
    builder
        .module_entry(ModuleEntry::Export {
            local: name,
            exported: name,
        })
        .unwrap();
    builder
        .emit(Instruction::Return { src: Register(0) })
        .unwrap();
    ready(builder.finish(&host, &mut memory)).unwrap()
}

/// Restoring an internal eval image retains its goal. A changed goal cannot
/// authorize a top-level script or module to read the caller's new.target.
#[test]
fn restored_eval_goal() {
    let host = Storage::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let options = CompileOptions {
        goal: Goal::Eval,
        strict: true,
    };
    let (mut builder, mut memory) = ready(Builder::new(
        &host,
        &mut budget,
        include_str!("cases/restored_eval_goal_source.raw.js"),
        options,
        Layout {
            registers: 1,
            constants: 0,
            instructions: 2,
        },
    ))
    .unwrap();
    builder
        .emit(Instruction::NewTarget { dst: Register(0) })
        .unwrap();
    builder
        .emit(Instruction::Return { src: Register(0) })
        .unwrap();
    let program = ready(builder.finish(&host, &mut memory)).unwrap();
    let mut programs = Programs::new();
    let id = ready(programs.adopt(&host, program.with_reservation(memory).unwrap())).unwrap();
    let (mut atoms, saved) = save(&programs, &budget);
    let (restored, _) = restore(&host, &atoms, &saved, &policy).unwrap();
    assert_eq!(restored.borrowed(id).unwrap().options(), options);
    assert_eq!(restored.source_of(id).unwrap(), None);
    assert_eq!(atoms[3], Atom::U8(1));
    atoms[3] = Atom::U8(0);
    assert!(matches!(
        restore(&host, &atoms, &saved, &policy),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
    atoms[3] = Atom::U8(1);
    assert_eq!(atoms[5], Atom::U8(2));
    for tag in [0, 1, 3] {
        atoms[5] = Atom::U8(tag);
        assert!(restore(&host, &atoms, &saved, &policy).is_err());
    }
}

/// Restored closure and module IDs, source spanning a UTF-8 chunk boundary,
/// spare slots and later growth match uninterrupted execution.
#[test]
fn retained_snapshots() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut programs = Programs::new();
        let mut budget = Budget::new(&policy);
        let (empty, checkpoint) = save(&programs, &budget);
        let (restored, balance) = restore(&host, &empty, &checkpoint, &policy).unwrap();
        assert!(matches!(
            restored.borrowed(CodeId(0)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(balance.used(Resource::MemoryBytes), 0);

        let module = module();
        for program in [&code(), &module, &code()] {
            ready(programs.retain(&host, &mut budget, program)).unwrap();
        }
        let (atoms, saved) = save(&programs, &budget);
        let (mut restored, mut balance) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(save(&restored, &balance).0, atoms);
        restored.function(CodeId(0), FunctionId(0)).unwrap();
        assert!(matches!(
            restored.function(CodeId(1), FunctionId(0)),
            Err(Fault::InvalidState)
        ));
        let dependency = restored.borrowed(CodeId(1)).unwrap();
        assert_eq!(dependency.source(), module.source());
        assert_eq!(
            dependency.module_entry(ModuleEntryId(1)),
            module.module_entry(ModuleEntryId(1))
        );
        for _ in 0..2 {
            assert_eq!(
                ready(programs.retain(&host, &mut budget, &module)).unwrap(),
                ready(restored.retain(&host, &mut balance, &module)).unwrap()
            );
            for &resource in Resource::ALL {
                assert_eq!(budget.used(resource), balance.used(resource));
            }
        }
    }
}

/// Truncation or an invalid table extent, version, selector, source, work
/// count, function header or instruction releases all prior images.
#[test]
fn broken_snapshots() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let code = code();
    for _ in 0..2 {
        ready(programs.retain(&host, &mut budget, &code)).unwrap();
    }
    let (atoms, saved) = save(&programs, &budget);
    let origin = 3 + (atoms.len() - 3) / 2;
    let header = origin + 1;
    let work = u64::try_from(code.verify_work()).unwrap();
    for (index, atom) in [
        (1, Atom::U32(3)),
        (1, Atom::U32(0)),
        (2, Atom::U32(u32::MAX)),
        (origin, Atom::U8(255)),
        (header, Atom::U32(u32::MAX)),
        (header + 1, Atom::U8(255)),
        (header + 2, Atom::U8(2)),
        (header + 3, Atom::U64(u64::MAX)),
        (header + 4, Atom::U32(0)),
        (header + 6, Atom::U32(0)),
        (header + 9, Atom::U32(1)),
        (header + 10, Atom::U64(work - 1)),
        (header + 10, Atom::U64(work + 1)),
        (header + 11, Atom::U8(255)),
        (header + 11 + code.source_len(), Atom::U8(255)),
        (atoms.len() - 1, Atom::U8(255)),
    ] {
        let mut invalid = atoms.clone();
        invalid[index] = atom;
        assert!(
            restore(&host, &invalid, &saved, &policy).is_err(),
            "field {index}"
        );
    }
    drop(programs);
    for policy in [Policy::default(), Policy::permissive()] {
        for end in 0..atoms.len() {
            let error = restore(&host, &atoms[..end], &saved, &policy).err();
            assert!(
                matches!(error, Some(SnapshotError::Incomplete)),
                "prefix {end}: {error:?}"
            );
            assert_eq!(Arc::strong_count(&host.short_code), 1);
            assert_eq!(Arc::strong_count(&host.short_slots), 1);
        }
        let (restored, balance) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(save(&restored, &balance).0, atoms);
    }
}

/// Growth and restore preserve distinct referrers for repeated source
/// programs and never promote an unassociated generated script or eval.
#[test]
fn referrer_identity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut programs = Programs::new();
        let script = code();
        let eval = code_with_goal(Goal::Eval);
        assert!(matches!(
            ready(programs.retain(&host, &mut budget, &eval)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let first = ready(programs.retain(&host, &mut budget, &script)).unwrap();
        // Growth and module admission preserve an earlier script's loader identity.
        let original = programs.referrer(&budget, first).unwrap().into_parts().0;
        let copy = ready(script.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(programs.adopt(&host, copy)).unwrap();
        let second = ready(programs.retain(&host, &mut budget, &script)).unwrap();
        let module = ready(programs.retain(&host, &mut budget, &module())).unwrap();
        assert_ne!(first, second);
        let (atoms, saved) = save(&programs, &budget);
        let (restored, reloaded) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(
            programs.referrer(&budget, first).unwrap().into_parts().0,
            original
        );
        assert_ne!(
            restored.referrer(&reloaded, first).unwrap().into_parts().0,
            original
        );
        for (table, payer) in [(&programs, &budget), (&restored, &reloaded)] {
            assert!(matches!(
                table.referrer(payer, detached),
                Err(Fault::InvalidState)
            ));
            for id in [first, second, module] {
                assert_eq!(table.source_of(id).unwrap(), Some(id));
            }
            assert_eq!(table.source_of(detached).unwrap(), None);
            for invalid in [4, u32::MAX] {
                assert!(matches!(
                    table.source_of(CodeId(invalid)),
                    Err(Fault::InvalidState)
                ));
            }
        }
    }
}

/// Every generated referrer must identify a distinct earlier source, even
/// after nested compilation and restore. Reject dangling and chained links.
#[test]
fn inherited_referrers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut programs = Programs::new();
        let module = ready(programs.retain(&host, &mut budget, &module())).unwrap();
        let eval = code_with_goal(Goal::Eval);
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let child = ready(programs.adopt_from(&host, code, Some(module))).unwrap();
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(programs.adopt(&host, code)).unwrap();
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let unassociated = ready(programs.adopt_from(&host, code, Some(detached))).unwrap();
        let offset = save(&programs, &budget).0.len();
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let nested = ready(programs.adopt_from(&host, code, Some(child))).unwrap();
        let (mut atoms, checkpoint) = save(&programs, &budget);
        let (restored, _) = restore(&host, &atoms, &checkpoint, &policy).unwrap();
        for table in [&programs, &restored] {
            for generated in [child, nested] {
                assert_eq!(table.source_of(generated).unwrap(), Some(module));
            }
            assert_eq!(table.source_of(unassociated).unwrap(), None);
        }
        assert_eq!(
            &atoms[offset..offset + 2],
            &[Atom::U8(2), Atom::U32(module.0)]
        );
        for invalid in [child.0, detached.0, nested.0, nested.0 + 1, u32::MAX] {
            atoms[offset + 1] = Atom::U32(invalid);
            assert!(matches!(
                restore(&host, &atoms, &checkpoint, &policy),
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        }
        atoms[offset + 1] = Atom::U32(module.0);
        atoms[offset + 3] = Atom::U8(0);
        assert!(matches!(
            restore(&host, &atoms, &checkpoint, &policy),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
    }
}

/// Invalid referrers and goals fail atomically and refund the generated
/// program's storage before it can acquire a code ID.
#[test]
fn invalid_adoption_origin() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let mut programs = Programs::new();
    let source = ready(programs.retain(&host, &mut budget, &code())).unwrap();
    let before = budget.used(Resource::MemoryBytes);
    for (code, caller) in [
        (code(), source),
        (module(), source),
        (code_with_goal(Goal::Eval), CodeId(1)),
    ] {
        let memory = budget
            .reserve(&host, live::MemoryBytes, code.byte_len())
            .unwrap();
        assert!(matches!(
            ready(programs.adopt_from(&host, code.with_reservation(memory).unwrap(), Some(caller))),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            programs.borrowed(CodeId(1)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert_eq!(budget.used(Resource::Modules), 0);
    }
}

/// Identical referring sources have separate load histories. Successful
/// namespaces and thrown values survive growth and restore independently.
#[test]
fn completed_imports() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let first = ready(table.retain(&host, &mut budget, &code())).unwrap();
        let second = ready(table.retain(&host, &mut budget, &code())).unwrap();
        let specifier = StringId::new(90);
        let namespace = ObjectId::new(40);
        let reason = Value::Object(ObjectId::new(41));
        let good = ready(table.retain(&host, &mut budget, &module())).unwrap();
        table
            .record_load(&host, &mut budget, good, first, specifier, Ok(namespace))
            .unwrap();
        let bad = ready(table.retain(&host, &mut budget, &module())).unwrap();
        table
            .record_load(&host, &mut budget, bad, second, specifier, Err(reason))
            .unwrap();
        let extra = ready(table.retain(&host, &mut budget, &module())).unwrap();
        let (atoms, saved) = save(&table, &budget);
        let (mut restored, mut balance) = restore(&host, &atoms, &saved, &policy).unwrap();
        for (programs, b) in [(&mut table, &mut budget), (&mut restored, &mut balance)] {
            for (root, caller, name) in [
                (extra, first, specifier),
                (good, first, StringId::new(91)),
                (first, second, specifier),
                (extra, extra, specifier),
            ] {
                assert!(matches!(
                    programs.record_load(&host, b, root, caller, name, Err(Value::Null)),
                    Err(Fault::InvalidState)
                ));
            }
            let hit = programs
                .loaded(&host, b, first, specifier)
                .unwrap()
                .unwrap();
            assert_eq!((hit.code(), hit.result()), (good, Ok(namespace)));
            let hit = programs
                .loaded(&host, b, second, specifier)
                .unwrap()
                .unwrap();
            assert_eq!((hit.code(), hit.result()), (bad, Err(reason)));
            assert_eq!(
                programs.loaded(&host, b, first, StringId::new(91)).unwrap(),
                None
            );
            assert!(programs.owns_namespace(good, namespace).unwrap());
            assert!(!programs.owns_namespace(good, ObjectId::new(41)).unwrap());
            assert!(!programs.owns_namespace(bad, namespace).unwrap());
            assert!(!programs.owns_namespace(extra, namespace).unwrap());
        }
    }
}

/// Only distinct requests from original earlier sources may be restored.
/// Forging the last entry must also refund all earlier provisional images.
#[test]
fn invalid_load_records() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let source = ready(table.retain(&host, &mut budget, &code())).unwrap();
        let eval = code_with_goal(Goal::Eval);
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let child = ready(table.adopt_from(&host, code, Some(source))).unwrap();
        let code = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(table.adopt(&host, code)).unwrap();
        let other = ready(table.retain(&host, &mut budget, &module())).unwrap();
        table
            .record_load(
                &host,
                &mut budget,
                other,
                source,
                StringId::new(20),
                Err(Value::Null),
            )
            .unwrap();
        let root_offset = save(&table, &budget).0.len();
        let root = ready(table.retain(&host, &mut budget, &module())).unwrap();
        let name = StringId::new(21);
        let result = Ok(ObjectId::new(42));
        for caller in [child, detached, root, CodeId(u32::MAX)] {
            assert!(matches!(
                table.record_load(&host, &mut budget, root, caller, name, result),
                Err(Fault::InvalidState)
            ));
        }
        table
            .record_load(&host, &mut budget, root, source, name, result)
            .unwrap();
        let (atoms, saved) = save(&table, &budget);
        let last = atoms.len() - 5;
        assert_eq!(
            &atoms[last..],
            &[
                Atom::U8(1),
                Atom::U32(source.0),
                Atom::U32(21),
                Atom::U8(1),
                Atom::U32(42)
            ]
        );
        for (index, atom) in [
            (root_offset, Atom::U8(1)),
            (last, Atom::U8(255)),
            (last + 1, Atom::U32(child.0)),
            (last + 1, Atom::U32(detached.0)),
            (last + 1, Atom::U32(root.0)),
            (last + 1, Atom::U32(u32::MAX)),
            (last + 2, Atom::U32(20)),
            (last + 3, Atom::U8(2)),
        ] {
            let mut invalid = atoms.clone();
            invalid[index] = atom;
            let expected = if index == last || index == last + 3 {
                SnapshotError::Record(SnapshotRecordError::Flag)
            } else if index == last + 2 {
                SnapshotError::Invalid
            } else {
                SnapshotError::Record(SnapshotRecordError::Reference)
            };
            assert_eq!(
                restore(&host, &invalid, &saved, &policy).err(),
                Some(expected)
            );
        }
        let mut stream = Input(atoms.iter());
        let (mut input, mut b) = Decoder::new(&host, &mut stream, &saved, &policy, 7).unwrap();
        let restored = ready(Programs::read_snapshot(&host, &mut b, &mut input)).unwrap();
        for short in [&host.short_code, &host.short_slots] {
            short.store(true, Relaxed);
            assert!(matches!(
                restored.check_loads(&mut input, |_, _| Ok(true)),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
            short.store(false, Relaxed);
        }
        assert!(matches!(
            restored.check_loads(&mut input, |_, _| Err(Fault::Capacity)),
            Err(SnapshotError::Fault(Fault::Capacity))
        ));
        assert!(matches!(
            restored.check_loads(&mut input, |_, load| Ok(load.result().is_err())),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
    }
}

/// Load lookup and publication charge spent fuel across restore and
/// never publish through cancellation or a shortened host view.
#[test]
fn load_limits_and_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let source = ready(table.retain(&host, &mut budget, &code())).unwrap();
        let root = ready(table.retain(&host, &mut budget, &module())).unwrap();
        let name = StringId::new(23);
        let ns = ObjectId::new(24);
        let (atoms, saved) = save(&table, &budget);
        for extra in [0, 2, 3] {
            let mut ceiling = policy.clone();
            ceiling.set(
                Resource::Fuel,
                Limit::Finite(budget.used(Resource::Fuel) + extra),
            );
            let (mut restored, mut b) = restore(&host, &atoms, &saved, &ceiling).unwrap();
            let result = restored.record_load(&host, &mut b, root, source, name, Ok(ns));
            if extra == 3 {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            }
            assert_eq!(restored.owns_namespace(root, ns).unwrap(), extra == 3);
        }
        for short in [&host.short_code, &host.short_slots] {
            short.store(true, Relaxed);
            assert!(matches!(
                table.record_load(&host, &mut budget, root, source, name, Ok(ns)),
                Err(Fault::Capacity)
            ));
            short.store(false, Relaxed);
            assert!(!table.owns_namespace(root, ns).unwrap());
        }
        *host.cancel_after.lock().unwrap() = Some(2);
        assert!(matches!(
            table.record_load(&host, &mut budget, root, source, name, Ok(ns)),
            Err(Fault::Cancelled)
        ));
        assert!(!table.owns_namespace(root, ns).unwrap());
    }
}

/// Restore enforces the live storage limit even with zero verification credit.
/// It preserves work and fuel already spent by the guest.
#[test]
fn snapshot_limits() {
    let host = Storage::default();
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let code = code();
    for _ in 0..2 {
        ready(programs.retain(&host, &mut budget, &code)).unwrap();
    }
    let (atoms, saved) = save(&programs, &budget);
    policy.set(Resource::VerifyWork, Limit::Finite(0));
    policy.set(Resource::Fuel, Limit::Finite(budget.used(Resource::Fuel)));
    let (table, restored) = restore(&host, &atoms, &saved, &policy).unwrap();
    assert_eq!(table.borrowed(CodeId(1)).unwrap().source(), code.source());
    for resource in [Resource::VerifyWork, Resource::Fuel] {
        assert_eq!(restored.used(resource), budget.used(resource));
        assert_eq!(restored.policy().limit(resource), policy.limit(resource));
    }
    {
        let resource = Resource::MemoryBytes;
        let limit = budget.used(resource);
        let mut policy = policy.clone();
        for below in [0, limit - 1] {
            policy.set(resource, Limit::Finite(below));
            assert!(matches!(
                restore(&host, &atoms, &saved, &policy),
                Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource
            ));
        }
        policy.set(resource, Limit::Finite(limit));
        restore(&host, &atoms, &saved, &policy).unwrap();
    }
}

/// Refusal, wrong capacity and dropped pending requests at every storage
/// boundary release earlier images and allow retry with the same checkpoint.
#[test]
fn snapshot_storage_errors() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut programs = Programs::new();
        for _ in 0..2 {
            ready(programs.retain(&host, &mut budget, &code())).unwrap();
        }
        let (atoms, saved) = save(&programs, &budget);
        for (cell, skip) in [(&host.slots, 0), (&host.code, 0), (&host.code, 1)] {
            for mode in [Mode::Refuse, Mode::Short, Mode::Long] {
                *cell.lock().unwrap() = mode;
                host.skip_code.store(skip, Relaxed);
                let result = restore(&host, &atoms, &saved, &policy);
                if matches!(mode, Mode::Refuse) {
                    assert!(matches!(result, Err(SnapshotError::Fault(Fault::Host(_)))));
                } else {
                    assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                }
            }
            *cell.lock().unwrap() = Mode::Pending;
            host.skip_code.store(skip, Relaxed);
            let mut input = Input(atoms.iter());
            let (mut decoder, mut balance) =
                Decoder::new(&host, &mut input, &saved, &policy, 7).unwrap();
            {
                let pending = pin!(Programs::read_snapshot(&host, &mut balance, &mut decoder));
                assert!(
                    pending
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            }
            assert_eq!(balance.used(Resource::MemoryBytes), 0);
            *cell.lock().unwrap() = Mode::Success;
            restore(&host, &atoms, &saved, &policy).unwrap();
        }
    }
}

/// Cancellation at every poll through a multi-image restore returns a
/// terminal host fault even when all quotas are disabled.
#[test]
fn cancelled_snapshot() {
    let policy = Policy::permissive();
    let host = Storage::default();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    for _ in 0..3 {
        ready(programs.retain(&host, &mut budget, &code())).unwrap();
    }
    let (atoms, saved) = save(&programs, &budget);
    for poll in 0..1000 {
        *host.cancel_after.lock().unwrap() = Some(poll);
        let result = restore(&host, &atoms, &saved, &policy);
        if result.is_ok() {
            return;
        }
        assert!(matches!(
            result,
            Err(SnapshotError::Fault(Fault::Cancelled))
        ));
    }
    panic!("never reached the commit point");
}

/// A module consumes one live entry whether it was copied, adopted or
/// restored. The guest stream cannot reduce the trusted retained count.
#[test]
fn module_count() {
    let host = Storage::default();
    let mut policy = Policy::permissive();
    let mut programs = Programs::new();
    let mut budget = Budget::new(&policy);
    let code = module();
    *host.slots.lock().unwrap() = Mode::Refuse;
    let guard = budget
        .reserve(&host, live::MemoryBytes, code.byte_len())
        .unwrap();
    assert!(matches!(
        ready(programs.adopt(&host, code.with_reservation(guard).unwrap())),
        Err(Fault::Host(_))
    ));
    assert_eq!(budget.used(Resource::Modules), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert!(matches!(
        programs.registry(&budget),
        Err(Fault::InvalidState)
    ));
    *host.slots.lock().unwrap() = Mode::Success;
    ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let code = module();
    let guard = budget
        .reserve(&host, live::MemoryBytes, code.byte_len())
        .unwrap();
    ready(programs.adopt(&host, code.with_reservation(guard).unwrap())).unwrap();
    assert_eq!(budget.used(Resource::Modules), 2);
    let (atoms, saved) = save(&programs, &budget);
    *host.slots.lock().unwrap() = Mode::Refuse;
    for limit in [0, 1] {
        policy.set(Resource::Modules, Limit::Finite(limit));
        assert!(matches!(
            restore(&host, &atoms, &saved, &policy),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
    }
    *host.slots.lock().unwrap() = Mode::Success;
    policy.set(Resource::Modules, Limit::Finite(2));
    let (mut restored, mut budget) = restore(&host, &atoms, &saved, &policy).unwrap();
    assert_eq!(budget.used(Resource::Modules), 2);
    assert!(matches!(
        ready(restored.retain(&host, &mut budget, &module())),
        Err(Fault::Exhausted(Resource::Modules))
    ));
    let mut wrong = Budget::new(&Policy::permissive());
    wrong
        .charge(
            &host,
            Resource::MemoryBytes,
            saved.budget().used(Resource::MemoryBytes),
        )
        .unwrap();
    wrong.charge(&host, Resource::Modules, 1).unwrap();
    let checkpoint = Checkpoint::from_trusted_parts(&host, &wrong, saved.bytes()).unwrap();
    assert!(matches!(
        restore(&host, &atoms, &checkpoint, &policy),
        Err(SnapshotError::Record(SnapshotRecordError::Usage(
            Resource::Modules
        )))
    ));
}

/// A pending first module cannot lend a registry to a different payer's retry.
#[test]
fn abandoned_module_registry() {
    use jillclimb_value::ModuleIdentity;

    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut programs = Programs::new();
    let code = module();
    *host.slots.lock().unwrap() = Mode::Pending;
    {
        let future = programs.retain(&host, &mut budget, &code);
        assert!(
            pin!(future)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert_eq!(budget.used(Resource::Modules), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert!(matches!(
        programs.registry(&budget),
        Err(Fault::InvalidState)
    ));
    let mut retry = Budget::new(&Policy::permissive());
    *host.slots.lock().unwrap() = Mode::Success;
    let id = ready(programs.retain(&host, &mut retry, &code)).unwrap();
    let namespace = ObjectId::new(1);
    programs
        .share(&host, &mut retry, id, ModuleIdentity(1), namespace)
        .unwrap();
    let registry = programs.registry(&retry).unwrap();
    programs
        .evaluated(&host, &mut retry, registry, id, Ok(()))
        .unwrap();
    assert!(programs.owns_namespace(id, namespace).unwrap());
}

/// Suspended constructors can only retrieve their own topmost image.
/// Returning or discarding each image releases the temporary table in full.
#[test]
fn nested_pending_images() {
    let original = code_with_goal(Goal::Eval);
    let script = code();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut pending = Pending::new();
        let mut table = Programs::new();
        let wrong = ready(script.duplicate(&host, &mut budget)).unwrap();
        assert!(matches!(
            ready(pending.push(&host, wrong)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let mut tokens = Vec::new();
        for _ in 0..12 {
            let copy = ready(original.duplicate(&host, &mut budget)).unwrap();
            tokens.push(ready(pending.push(&host, copy)).unwrap());
        }
        let before = budget.used(Resource::MemoryBytes);
        assert!(matches!(
            pending.pop(&host, &mut budget, tokens[0]),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        while let Some(token) = tokens.pop() {
            let copy = pending.pop(&host, &mut budget, token).unwrap();
            assert_eq!(copy.program().source(), original.source());
            assert_eq!(copy.program().byte_len(), original.byte_len());
            if tokens.is_empty() {
                assert_eq!(
                    copy.budget().used(Resource::MemoryBytes),
                    copy.program().byte_len()
                );
                assert!(pending.is_empty());
                let id = ready(table.adopt(&host, copy)).unwrap();
                assert_eq!(id, CodeId(0));
            }
        }
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            original.byte_len() + size_of::<ProgramSlot<View<u8>>>()
        );
    }
}

/// Neither a previous suspension nor another evaluation at the same depth
/// may select a replacement image, even when its charge and shape match.
#[test]
fn pending_callback_identity() {
    let host = Storage::default();
    let first = code_with_goal(Goal::Eval);
    let replacement = code_with_source(Goal::Eval, include_str!("cases/replacement_arrow.raw.js"));
    let mut left = Pending::new();
    let mut right = Pending::new();
    let mut a = Budget::new(&Policy::permissive());
    let mut b = Budget::new(&Policy::permissive());
    let code = ready(first.duplicate(&host, &mut a)).unwrap();
    let old = ready(left.push(&host, code)).unwrap();
    let code = ready(first.duplicate(&host, &mut b)).unwrap();
    let other = ready(right.push(&host, code)).unwrap();
    drop(left.pop(&host, &mut a, old).unwrap());
    let code = ready(replacement.duplicate(&host, &mut a)).unwrap();
    let current = ready(left.push(&host, code)).unwrap();
    let balance = (a.used(Resource::MemoryBytes), a.used(Resource::Fuel));
    for stale in [other, old] {
        assert!(matches!(
            left.pop(&host, &mut a, stale),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(
        (a.used(Resource::MemoryBytes), a.used(Resource::Fuel)),
        balance
    );
    for (stack, budget, token, expected) in [
        (left, &mut a, current, replacement.source()),
        (right, &mut b, other, first.source()),
    ] {
        let mut stack = stack;
        let copy = stack.pop(&host, budget, token).unwrap();
        assert_eq!(copy.program().source(), expected);
        assert!(stack.is_empty());
    }
    assert_eq!(a.used(Resource::MemoryBytes), 0);
    assert_eq!(b.used(Resource::MemoryBytes), 0);
}

/// Failed growth and abandoned requests leave the prefix and its charge
/// intact under either preset. A later successful push may reuse the slot.
#[test]
fn pending_growth_faults() {
    let original = code_with_goal(Goal::Eval);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut pending = Pending::new();
        let copy = ready(original.duplicate(&host, &mut budget)).unwrap();
        let token = ready(pending.push(&host, copy)).unwrap();
        let before = budget.used(Resource::MemoryBytes);
        for mode in [Mode::Refuse, Mode::Short, Mode::Long, Mode::Pending] {
            *host.slots.lock().unwrap() = mode;
            let copy = ready(original.duplicate(&host, &mut budget)).unwrap();
            {
                let mut task = pin!(pending.push(&host, copy));
                let result = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                assert!(matches!(
                    (mode, result),
                    (Mode::Pending, Poll::Pending)
                        | (Mode::Refuse, Poll::Ready(Err(Fault::Host(_))))
                        | (Mode::Short | Mode::Long, Poll::Ready(Err(Fault::Capacity)))
                ));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), before);
        }
        *host.slots.lock().unwrap() = Mode::Success;
        let copy = ready(original.duplicate(&host, &mut budget)).unwrap();
        let second = ready(pending.push(&host, copy)).unwrap();
        for token in [second, token] {
            drop(pending.pop(&host, &mut budget, token).unwrap());
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert!(pending.is_empty());
    }
}

/// Reject an unknown version before requesting its buffer. A retry with
/// mixed supported versions upgrades each image and saves only current code.
#[test]
fn retained_program_versions() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut programs = Programs::new();
        for _ in 0..2 {
            ready(programs.retain(&host, &mut budget, &code())).unwrap();
        }
        let (mut atoms, saved) = save(&programs, &budget);
        // Skip the origin byte to change only the second nested version.
        let second = 4 + (atoms.len() - 3) / 2;
        atoms[second] = Atom::U32(jillclimb_bytecode::OLDEST_BYTECODE_VERSION - 1);
        host.skip_code.store(1, Relaxed);
        *host.code.lock().unwrap() = Mode::Refuse;
        assert!(matches!(
            restore(&host, &atoms, &saved, &policy),
            Err(SnapshotError::Version)
        ));
        assert_eq!(host.skip_code.load(Relaxed), 0);
        atoms[second] = Atom::U32(jillclimb_bytecode::OLDEST_BYTECODE_VERSION);
        *host.code.lock().unwrap() = Mode::default();
        let (migrated, restored) = restore(&host, &atoms, &saved, &policy).unwrap();
        atoms[second] = Atom::U32(jillclimb_bytecode::BYTECODE_VERSION);
        assert_eq!(save(&migrated, &restored).0, atoms);
        assert_eq!(
            restored.used(Resource::MemoryBytes),
            budget.used(Resource::MemoryBytes)
        );
    }
}

/// Isolate shared-load checks from the cost of decoding identical images.
#[test]
fn shared_identity_restore_work() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let module = module();
    let [small, large] = [128, 256].map(|n| {
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        for _ in 0..n {
            ready(table.retain(&host, &mut budget, &module)).unwrap();
        }
        let checks = |table: &Programs<Storage>, budget: &Budget| {
            let (atoms, checkpoint) = save(table, budget);
            *host.cancel_after.lock().unwrap() = Some(usize::MAX);
            let (restored, balance) = restore(&host, &atoms, &checkpoint, &policy).unwrap();
            let left = host.cancel_after.lock().unwrap().take().unwrap();
            assert_eq!(save(&restored, &balance).0, atoms);
            usize::MAX - left
        };
        let baseline = checks(&table, &budget);
        for index in 0..n {
            table
                .share(
                    &host,
                    &mut budget,
                    CodeId(index),
                    jillclimb_value::ModuleIdentity(u64::from(index) << 32),
                    ObjectId::new(index),
                )
                .unwrap();
        }
        checks(&table, &budget) - baseline
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// An outer heap rollback must never turn a cached module identity into a
/// reference to the next object that happens to occupy the same slot.
#[test]
fn import_meta_survives_batch_rollback() {
    let host = Storage::default();
    let mut programs = Programs::new();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    ready(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    let attempted = {
        let mut outer = heap.batch();
        let mut inner = outer.batch();
        let result = ready(programs.import_meta(&host, &mut budget, &mut inner, id));
        inner.commit();
        result
    };
    let after = budget.used(Resource::Fuel);
    let other = heap
        .create_object(
            &host,
            &mut budget,
            jillclimb_heap::ObjectKind::Ordinary,
            None,
        )
        .unwrap();
    let meta = ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap();
    assert_ne!(meta, other);
    assert!(matches!(attempted, Err(Fault::InvalidState)));
    assert_eq!(after, fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(
        ready(programs.import_meta(&host, &mut budget, &mut heap.batch(), id)).unwrap(),
        meta
    );
}

/// A cached module identity and a fresh one must use the same published heap.
#[test]
fn import_meta_requires_its_heap() {
    let host = Storage::default();
    let mut programs = Programs::new();
    let mut heap = Heap::new();
    let mut other = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let first = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let second = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let meta = ready(programs.import_meta(&host, &mut budget, &mut heap, first)).unwrap();
    let mut peer = Programs::new();
    assert_eq!(
        ready(peer.retain(&host, &mut budget, &module())).unwrap(),
        first
    );
    ready(other.reserve(&host, &mut budget, 2, 0)).unwrap();
    let unrelated = other
        .create_object(
            &host,
            &mut budget,
            jillclimb_heap::ObjectKind::Ordinary,
            None,
        )
        .unwrap();
    assert_eq!(meta, unrelated);
    let before = (
        budget.used(Resource::Fuel),
        budget.used(Resource::MemoryBytes),
    );
    // The heap also rejects a second table's first request.
    assert!(matches!(
        ready(peer.import_meta(&host, &mut budget, &mut heap, first)),
        Err(Fault::InvalidState)
    ));
    for code in [first, second] {
        assert!(matches!(
            ready(programs.import_meta(&host, &mut budget, &mut other, code)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(
        before,
        (
            budget.used(Resource::Fuel),
            budget.used(Resource::MemoryBytes)
        )
    );
    assert_eq!(
        meta,
        ready(programs.import_meta(&host, &mut budget, &mut heap, first)).unwrap()
    );
    assert_ne!(
        meta,
        ready(programs.import_meta(&host, &mut budget, &mut heap, second)).unwrap()
    );
}

/// A second table's equal live balance cannot pay for a move or release a parked image.
#[test]
fn program_storage_has_one_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let original = code_with_goal(Goal::Eval);
        let mut a = Budget::new(&policy);
        let mut b = Budget::new(&policy);
        let mut pending = Pending::new();
        let mut other = Pending::new();
        let copy = ready(original.duplicate(&host, &mut a)).unwrap();
        let token = ready(pending.push(&host, copy)).unwrap();
        let copy = ready(original.duplicate(&host, &mut b)).unwrap();
        let other_token = ready(other.push(&host, copy)).unwrap();
        let before = (b.used(Resource::MemoryBytes), b.used(Resource::Fuel));
        assert!(matches!(
            pending.pop(&host, &mut b, token),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            before,
            (b.used(Resource::MemoryBytes), b.used(Resource::Fuel))
        );
        for (table, budget, image) in [
            (&mut pending, &mut a, token),
            (&mut other, &mut b, other_token),
        ] {
            drop(table.pop(&host, budget, image).unwrap());
        }
        assert_eq!(a.used(Resource::MemoryBytes), 0);
        assert_eq!(b.used(Resource::MemoryBytes), 0);
    }
}

/// A table replacement cannot return its old capacity to the wrong meter.
#[test]
fn retained_images_require_the_table_payer() {
    let host = Storage::default();
    let mut a = Budget::new(&Policy::permissive());
    let mut b = Budget::new(&Policy::permissive());
    let mut table = Programs::new();
    let mut other = Programs::new();
    let script = code();
    let first = ready(table.retain(&host, &mut a, &script)).unwrap();
    ready(other.retain(&host, &mut b, &script)).unwrap();
    let before = (b.used(Resource::MemoryBytes), b.used(Resource::Fuel));
    assert!(matches!(
        ready(table.retain(&host, &mut b, &script)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        before,
        (b.used(Resource::MemoryBytes), b.used(Resource::Fuel))
    );
    assert_eq!(table.borrowed(first).unwrap().source(), script.source());
    assert_eq!(
        ready(table.retain(&host, &mut a, &script)).unwrap(),
        CodeId(1)
    );
}

/// A stopped payer cannot claim a fresh heap after the host clears its signal.
#[test]
fn a_cancelled_module_cannot_pin_a_fresh_heap() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    host.stop_on_borrow.cancelled.store(true, Relaxed);
    assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    host.stop_on_borrow.cancelled.store(false, Relaxed);
    let mut heap = Heap::new();
    assert!(matches!(
        programs.install_module(&host, &mut budget, &mut heap, id),
        Err(Fault::Cancelled)
    ));
    assert!(matches!(
        programs.link_heap(&budget, &mut heap),
        Err(Fault::Cancelled)
    ));
    assert!(!heap.has_programs());
    let mut next = Budget::new(&policy);
    let mut replacement = Programs::new();
    let code = ready(replacement.retain(&host, &mut next, &module())).unwrap();
    replacement
        .install_module(&host, &mut next, &mut heap, code)
        .unwrap();
}

/// Restoring a module fixes its heap even before import.meta is requested.
#[test]
fn restored_module_keeps_its_heap_before_import_meta() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let mut programs = Programs::new();
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    programs
        .install_module(&host, &mut budget, &mut heap, id)
        .unwrap();

    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, 7).unwrap();
    programs.write_snapshot(&mut out).unwrap();
    heap.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();

    let mut reader = Input(stream.0.iter());
    let (mut input, mut payer) = Decoder::new(&host, &mut reader, &checkpoint, &policy, 7).unwrap();
    let mut table = ready(Programs::read_snapshot(&host, &mut payer, &mut input)).unwrap();
    let mut original = ready(Heap::read_snapshot(&host, &mut payer, &mut input)).unwrap();
    table
        .link_meta(&payer, &mut input, Some(&mut original))
        .unwrap();
    input.reconcile(&payer).unwrap();
    input.finish().unwrap();
    let mut spare = Heap::new();
    assert!(matches!(
        table.install_module(&host, &mut payer, &mut spare, id),
        Err(Fault::InvalidState)
    ));
    assert!(!spare.has_programs());
    ready(table.import_meta(&host, &mut payer, &mut original, id)).unwrap();
}

/// Matching metadata IDs from independent restores cannot bind the wrong heap.
#[test]
fn restored_import_meta_requires_both_payers() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let mut programs = Programs::new();
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let meta = ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap();

    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, 7).unwrap();
    programs.write_snapshot(&mut out).unwrap();
    heap.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();

    let mut reader = Input(stream.0.iter());
    let (mut input, mut payer) = Decoder::new(&host, &mut reader, &checkpoint, &policy, 7).unwrap();
    let mut table = ready(Programs::read_snapshot(&host, &mut payer, &mut input)).unwrap();
    let mut original = ready(Heap::read_snapshot(&host, &mut payer, &mut input)).unwrap();
    let mut reader = Input(stream.0.iter());
    let (mut peer, mut other) = Decoder::new(&host, &mut reader, &checkpoint, &policy, 7).unwrap();
    let mut second = ready(Programs::read_snapshot(&host, &mut other, &mut peer)).unwrap();
    let mut foreign = ready(Heap::read_snapshot(&host, &mut other, &mut peer)).unwrap();
    for budget in [&payer, &other] {
        assert!(matches!(
            table.link_meta(budget, &mut input, Some(&mut foreign)),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
    }
    // An invalid target must not acquire a code registry on failure.
    let mut missing = Heap::new();
    assert!(
        table
            .link_meta(&payer, &mut input, Some(&mut missing))
            .is_err()
    );
    let registry = table.registry(&payer).unwrap();
    assert!(matches!(
        missing.check_programs::<Infallible>(registry),
        Err(Fault::InvalidState)
    ));
    table
        .link_meta(&payer, &mut input, Some(&mut original))
        .unwrap();
    second
        .link_meta(&other, &mut peer, Some(&mut foreign))
        .unwrap();
    assert_eq!(
        ready(table.import_meta(&host, &mut payer, &mut original, id)).unwrap(),
        meta
    );
    assert_eq!(
        ready(second.import_meta(&host, &mut other, &mut foreign, id)).unwrap(),
        meta
    );
    // Rejecting a replay cannot claim a spare heap for the live table.
    let mut spare = Heap::new();
    assert!(matches!(
        table.link_meta(&payer, &mut input, Some(&mut spare)),
        Err(SnapshotError::Invalid)
    ));
    assert!(matches!(
        table.invocation(&payer, &spare, id),
        Err(Fault::InvalidState)
    ));
    second.link_heap(&other, &mut spare).unwrap();
    input.reconcile(&payer).unwrap();
    peer.reconcile(&other).unwrap();
    input.finish().unwrap();
    peer.finish().unwrap();
}

/// Cached module metadata must keep the ordinary brand required by restore.
/// A neighboring ordinary shell can still complete its initialization.
#[test]
fn import_meta_keeps_its_brand() {
    use jillclimb_heap::ObjectKind;

    let host = Storage::default();
    let mut programs = Programs::new();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    ready(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let shell = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let meta = ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let memory = budget.used(Resource::MemoryBytes);
    let proposed = ObjectKind::Error;
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, meta, proposed),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(meta).unwrap(), ObjectKind::Ordinary);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    heap.replace_kind(&host, &mut budget, shell, proposed)
        .unwrap();
    assert_eq!(heap.kind(shell).unwrap(), proposed);
    assert_eq!(
        ready(programs.import_meta(&host, &mut budget, &mut heap, id)).unwrap(),
        meta
    );
}

/// A peer with the same retained modules cannot register a completion,
/// inspect its result or pay for a search on the original table.
#[test]
fn module_search_requires_the_table_payer() {
    use jillclimb_value::ModuleIdentity;

    let host = Storage::default();
    let image = module();
    for policy in [Policy::default(), Policy::permissive()] {
        let prepare = || {
            let mut table = Programs::new();
            let mut budget = Budget::new(&policy);
            let source = ready(table.retain(&host, &mut budget, &code())).unwrap();
            let local = ready(table.retain(&host, &mut budget, &image)).unwrap();
            let shared = ready(table.retain(&host, &mut budget, &image)).unwrap();
            (table, budget, source, local, shared)
        };
        let (mut table, mut budget, source, local, shared) = prepare();
        let (_peer, mut peer, ..) = prepare();
        let name = StringId::new(0);
        let namespace = ObjectId::new(1);
        let identity = ModuleIdentity(1);
        let fuel = peer.used(Resource::Fuel);
        let load = table.record_load(&host, &mut peer, local, source, name, Err(Value::Null));
        let grant = table.share(&host, &mut peer, shared, identity, namespace);
        assert!(matches!(load, Err(Fault::InvalidState)));
        assert!(matches!(grant, Err(Fault::InvalidState)));
        table
            .record_load(&host, &mut budget, local, source, name, Err(Value::Null))
            .unwrap();
        table
            .share(&host, &mut budget, shared, identity, namespace)
            .unwrap();
        assert!(matches!(
            table.loaded(&host, &mut peer, source, name),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            table.matching_module(&host, &mut peer, identity, &image),
            Err(Fault::InvalidState)
        ));
        // Knowing the live registry cannot let a peer claim its only completion.
        let registry = table.registry(&budget).unwrap();
        assert!(matches!(
            table.evaluated(&host, &mut peer, registry, shared, Err(Value::Null)),
            Err(Fault::InvalidState)
        ));
        let spent = budget.used(Resource::Fuel);
        table
            .evaluated(&host, &mut budget, registry, shared, Ok(()))
            .unwrap();
        assert_eq!(budget.used(Resource::Fuel), spent);
        assert_eq!(peer.used(Resource::Fuel), fuel);
        assert!(
            table
                .loaded(&host, &mut budget, source, name)
                .unwrap()
                .is_some()
        );
        assert!(
            table
                .matching_module(&host, &mut budget, identity, &image)
                .unwrap()
                .is_some()
        );
    }
}

/// A host stop during the final slot borrow cannot publish a grant or outcome.
#[test]
fn stop_before_module_publication() {
    use jillclimb_value::ModuleIdentity;

    for evaluate in [false, true] {
        let host = Storage::default();
        let mut budget = Budget::new(&Policy::default());
        let mut table = Programs::new();
        let id = ready(table.retain(&host, &mut budget, &module())).unwrap();
        let namespace = ObjectId::new(1);
        let identity = ModuleIdentity(1);
        if evaluate {
            table
                .share(&host, &mut budget, id, identity, namespace)
                .unwrap();
            let registry = table.registry(&budget).unwrap();
            host.stop_on_borrow.armed.store(true, Relaxed);
            let result = table.evaluated(&host, &mut budget, registry, id, Err(Value::Null));
            assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
            assert!(table.shared(id).unwrap().unwrap().outcome().is_none());
        } else {
            host.stop_on_borrow.armed.store(true, Relaxed);
            let result = table.share(&host, &mut budget, id, identity, namespace);
            assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
            assert!(table.shared(id).unwrap().is_none());
        }
    }
}

/// Equal host views may still report cancellation only between the calls.
#[test]
fn stop_between_views_leaves_the_completion_unpublished() {
    use jillclimb_value::ModuleIdentity;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let id = ready(table.retain(&host, &mut budget, &module())).unwrap();
        table
            .share(&host, &mut budget, id, ModuleIdentity(1), ObjectId::new(1))
            .unwrap();
        let registry = table.registry(&budget).unwrap();
        let fuel = budget.used(Resource::Fuel);
        let bytes = budget.used(Resource::MemoryBytes);
        host.stop_on_borrow.cancel_read.store(1, Relaxed);
        host.stop_on_borrow.clear_on_write.store(true, Relaxed);
        let result = table.evaluated(&host, &mut budget, registry, id, Err(Value::Null));
        host.stop_on_borrow.cancelled.store(false, Relaxed);
        assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
        assert!(host.stop_on_borrow.clear_on_write.load(Relaxed));
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert!(table.shared(id).unwrap().unwrap().outcome().is_none());
    }
}

/// Poll every pair of borrowed views, including both sides of a growth.
#[test]
fn stop_between_views_leaves_the_program_unpublished() {
    for policy in [Policy::default(), Policy::permissive()] {
        let image = module();
        // A growth validates its allocation, borrows the replacement,
        // then borrows the old bank. With room to append, only the
        // current bank is borrowed.
        for (prior, read) in [(0, 2), (1, 2), (1, 3), (3, 1)] {
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            let mut table = Programs::new();
            for i in 0..prior {
                assert_eq!(
                    ready(table.retain(&host, &mut budget, &image)).unwrap(),
                    CodeId(i)
                );
            }
            let bytes = budget.used(Resource::MemoryBytes);
            host.stop_on_borrow.cancel_read.store(read, Relaxed);
            host.stop_on_borrow.clear_on_write.store(true, Relaxed);
            let result = ready(table.retain(&host, &mut budget, &image));
            host.stop_on_borrow.cancelled.store(false, Relaxed);
            assert!(
                matches!(result, Err(Fault::Cancelled)),
                "{prior}/{read}: {result:?}"
            );
            assert!(host.stop_on_borrow.clear_on_write.load(Relaxed));
            assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(
                budget.used(Resource::Modules),
                usize::try_from(prior).unwrap()
            );
            assert_eq!(table.gc_len().unwrap(), usize::try_from(prior).unwrap());
            for i in 0..prior {
                assert_eq!(table.borrowed(CodeId(i)).unwrap().source(), image.source());
            }
        }
    }
}

/// Even a valid image cannot restore through an interrupted provider.
#[test]
fn stop_between_views_refunds_restored_programs() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let image = module();
        let id = ready(table.retain(&host, &mut budget, &image)).unwrap();
        let (atoms, saved) = save(&table, &budget);
        host.stop_on_borrow.cancel_read.store(2, Relaxed);
        host.stop_on_borrow.clear_on_write.store(true, Relaxed);
        let result = restore(&host, &atoms, &saved, &policy);
        host.stop_on_borrow.cancelled.store(false, Relaxed);
        assert!(matches!(
            result,
            Err(SnapshotError::Fault(Fault::Cancelled))
        ));
        assert!(host.stop_on_borrow.clear_on_write.load(Relaxed));
        let (again, restored) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(again.borrowed(id).unwrap().source(), image.source());
        assert_eq!(
            restored.used(Resource::MemoryBytes),
            budget.used(Resource::MemoryBytes)
        );
    }
}

/// A cancelled borrow must not transfer a parked image or its reservation.
#[test]
fn stop_between_views_keeps_a_parked_image_funded() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Pending::new();
        let eval = code_with_goal(Goal::Eval);
        let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let ticket = ready(stack.push(&host, image)).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);
        host.stop_on_borrow.cancel_read.store(1, Relaxed);
        host.stop_on_borrow.clear_on_write.store(true, Relaxed);
        assert!(matches!(
            stack.pop(&host, &mut budget, ticket),
            Err(Fault::Cancelled)
        ));
        host.stop_on_borrow.cancelled.store(false, Relaxed);
        assert!(host.stop_on_borrow.clear_on_write.load(Relaxed));
        assert!(matches!(
            stack.pop(&host, &mut budget, ticket),
            Err(Fault::Cancelled)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::Fuel), fuel);
    }
}

/// Reordering funded slots cannot substitute a different callback's executable.
#[test]
fn reordered_pending_images() {
    let host = Storage::default();
    let first = code_with_goal(Goal::Eval);
    let second = code_with_source(Goal::Eval, include_str!("cases/replacement_arrow.raw.js"));
    let mut pending = Pending::new();
    let mut budget = Budget::new(&Policy::permissive());
    let copy = ready(first.duplicate(&host, &mut budget)).unwrap();
    let parent = ready(pending.push(&host, copy)).unwrap();
    let copy = ready(second.duplicate(&host, &mut budget)).unwrap();
    let child = ready(pending.push(&host, copy)).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    host.stop_on_borrow.swap.store(true, Relaxed);
    assert!(matches!(
        pending.pop(&host, &mut budget, child),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    host.stop_on_borrow.swap.store(true, Relaxed);
    let copy = pending.pop(&host, &mut budget, child).unwrap();
    assert_eq!(copy.program().source(), second.source());
    drop(copy);

    // A displaced parent is still funded even if it occupies the spare slot.
    let before = budget.used(Resource::MemoryBytes);
    let copy = ready(second.duplicate(&host, &mut budget)).unwrap();
    host.stop_on_borrow.swap.store(true, Relaxed);
    assert!(matches!(
        ready(pending.push(&host, copy)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), before);
    host.stop_on_borrow.swap.store(true, Relaxed);
    let copy = pending.pop(&host, &mut budget, parent).unwrap();
    assert_eq!(copy.program().source(), first.source());
    drop(copy);
    assert!(pending.is_empty());
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Equal-shaped module slots cannot exchange their cached identities.
#[test]
fn displaced_programs() {
    let host = Storage::default();
    let mut programs = Programs::new();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let first = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let second = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let a = ready(programs.import_meta(&host, &mut budget, &mut heap, first)).unwrap();
    let b = ready(programs.import_meta(&host, &mut budget, &mut heap, second)).unwrap();
    assert_ne!(a, b);
    let memory = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    host.stop_on_borrow.swap.store(true, Relaxed);
    let wrong = ready(programs.import_meta(&host, &mut budget, &mut heap, first));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert!(matches!(
        programs.borrowed(second),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    host.stop_on_borrow.swap.store(true, Relaxed);
    assert_eq!(
        ready(programs.import_meta(&host, &mut budget, &mut heap, first)).unwrap(),
        a
    );
    assert_eq!(
        ready(programs.import_meta(&host, &mut budget, &mut heap, second)).unwrap(),
        b
    );
}

/// The right index and payer cannot authorize another table's completion.
#[test]
fn exchanged_programs() {
    use jillclimb_value::ModuleIdentity;

    let host = Storage::default();
    let image = module();
    let mut budget = Budget::new(&Policy::permissive());
    let mut first = Programs::new();
    let mut second = Programs::new();
    for (table, identity) in [
        (&mut first, ModuleIdentity(1)),
        (&mut second, ModuleIdentity(2)),
    ] {
        let code = ready(table.retain(&host, &mut budget, &image)).unwrap();
        assert_eq!(code, CodeId(0));
        table
            .share(&host, &mut budget, code, identity, ObjectId::new(0))
            .unwrap();
    }
    let memory = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    for table in [&mut first, &mut second] {
        let registry = table.registry(&budget).unwrap();
        host.stop_on_borrow.exchange.store(true, Relaxed);
        assert!(matches!(
            table.evaluated(&host, &mut budget, registry, CodeId(0), Ok(())),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            table.borrowed(CodeId(0)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    for (table, identity) in [
        (&mut second, ModuleIdentity(2)),
        (&mut first, ModuleIdentity(1)),
    ] {
        let registry = table.registry(&budget).unwrap();
        host.stop_on_borrow.exchange.store(true, Relaxed);
        table
            .evaluated(&host, &mut budget, registry, CodeId(0), Ok(()))
            .unwrap();
        assert_eq!(
            table.shared(CodeId(0)).unwrap().unwrap().identity(),
            identity
        );
    }
}

/// An abandoned module preserves the registry of existing script closures.
#[test]
fn aborted_module_keeps_script_registry() {
    let host = Storage::default();
    let mut table = Programs::new();
    let mut budget = Budget::new(&Policy::permissive());
    ready(table.retain(&host, &mut budget, &code())).unwrap();
    let registry = table.registry(&budget).unwrap();
    let mem = budget.used(Resource::MemoryBytes);
    *host.slots.lock().unwrap() = Mode::Pending;
    let module = module();
    {
        let mut future = pin!(table.retain(&host, &mut budget, &module));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert!(table.registry(&budget).unwrap() == registry);
    assert_eq!(budget.used(Resource::MemoryBytes), mem);
    assert_eq!(budget.used(Resource::Modules), 0);
    assert_eq!(table.borrowed(CodeId(0)).unwrap().source(), code().source());
    *host.slots.lock().unwrap() = Mode::Success;
    assert_eq!(
        ready(table.retain(&host, &mut budget, &module)).unwrap(),
        CodeId(1)
    );
    assert!(table.registry(&budget).unwrap() == registry);
    assert_eq!(table.borrowed(CodeId(0)).unwrap().source(), code().source());
}

/// Two restores of the same snapshot must not accept each other's rows.
/// Growth rolls back the earlier script when the module is out of place.
#[test]
fn restored_program_transfer() {
    use jillclimb_value::ModuleIdentity;

    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut original = Programs::new();
    let script = ready(original.retain(&host, &mut budget, &code())).unwrap();
    let image = module();
    let id = ready(original.retain(&host, &mut budget, &image)).unwrap();
    let namespace = ObjectId::new(0);
    original
        .share(&host, &mut budget, id, ModuleIdentity(1), namespace)
        .unwrap();
    let (atoms, checkpoint) = save(&original, &budget);
    let mut copies = [
        restore(&host, &atoms, &checkpoint, &policy).unwrap(),
        restore(&host, &atoms, &checkpoint, &policy).unwrap(),
    ];
    for (table, payer) in &mut copies {
        let registry = table.registry(payer).unwrap();
        host.stop_on_borrow.exchange.store(true, Relaxed);
        assert!(matches!(
            table.evaluated(&host, payer, registry, id, Err(Value::Null)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(table.retain(&host, payer, &image)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(table.source_of(script).unwrap(), Some(script));
        assert_eq!(payer.used(Resource::Modules), 1);
        assert_eq!(
            payer.used(Resource::MemoryBytes),
            budget.used(Resource::MemoryBytes)
        );
    }
    for (table, payer) in copies.iter_mut().rev() {
        let registry = table.registry(payer).unwrap();
        host.stop_on_borrow.exchange.store(true, Relaxed);
        table.evaluated(&host, payer, registry, id, Ok(())).unwrap();
        assert_eq!(
            ready(table.retain(&host, payer, &image)).unwrap(),
            CodeId(2)
        );
        assert!(table.owns_namespace(id, namespace).unwrap());
    }
}
/// Growth cannot carry an equal-position callback from another stack.
#[test]
fn exchanged_pending_growth() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let image = code_with_goal(Goal::Eval);
    let mut first = Pending::new();
    let mut second = Pending::new();
    let a = ready(first.push(&host, ready(image.duplicate(&host, &mut budget)).unwrap())).unwrap();
    let b = ready(second.push(&host, ready(image.duplicate(&host, &mut budget)).unwrap())).unwrap();
    let before = budget.used(Resource::MemoryBytes);
    for (stack, token) in [(&mut first, a), (&mut second, b)] {
        host.stop_on_borrow.exchange.store(true, Relaxed);
        assert!(matches!(
            stack.pop(&host, &mut budget, token),
            Err(Fault::InvalidState)
        ));
        let copy = ready(image.duplicate(&host, &mut budget)).unwrap();
        assert!(matches!(
            ready(stack.push(&host, copy)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
    for (stack, token) in [(&mut second, b), (&mut first, a)] {
        host.stop_on_borrow.exchange.store(true, Relaxed);
        drop(stack.pop(&host, &mut budget, token).unwrap());
        assert!(stack.is_empty());
    }
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Retirement can unwind after the funded prefix moved. A visible module
/// must agree with its charge. A parked image still needs its ticket.
#[test]
fn recover_during_retirement() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut table = Programs::new();
    let script = ready(table.retain(&host, &mut budget, &code())).unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    host.stop_on_borrow.panic_drop.store(true, Relaxed);
    let result = catch_unwind(AssertUnwindSafe(|| {
        ready(table.retain(&host, &mut budget, &module()))
    }));
    drop(result.unwrap_err());
    assert_eq!(budget.used(Resource::Modules), 1);
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        bytes + size_of::<Row>() + module().byte_len()
    );
    assert_eq!(
        table.borrowed(CodeId(1)).unwrap().source(),
        module().source()
    );
    let (atoms, checkpoint) = save(&table, &budget);
    let (restored, meter) = restore(&host, &atoms, &checkpoint, &policy).unwrap();
    assert_eq!(
        meter.used(Resource::MemoryBytes),
        budget.used(Resource::MemoryBytes)
    );
    assert_eq!(restored.borrowed(script).unwrap().source(), code().source());
    assert_eq!(
        ready(table.retain(&host, &mut budget, &module())).unwrap(),
        CodeId(2)
    );

    let mut budget = Budget::new(&policy);
    let mut pending = Pending::new();
    let eval = code_with_goal(Goal::Eval);
    let copy = ready(eval.duplicate(&host, &mut budget)).unwrap();
    let parent = ready(pending.push(&host, copy)).unwrap();
    host.stop_on_borrow.panic_drop.store(true, Relaxed);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let copy = ready(eval.duplicate(&host, &mut budget)).unwrap();
        ready(pending.push(&host, copy))
    }));
    drop(result.unwrap_err());
    let copy = pending.pop(&host, &mut budget, parent).unwrap();
    assert_eq!(copy.program().source(), eval.source());
    drop(copy);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// The last callback releases its funded bank even if retirement unwinds.
#[test]
fn terminal_callback_retirement() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut stack = Pending::new();
    let eval = code_with_goal(Goal::Eval);
    let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
    let token = ready(stack.push(&host, image)).unwrap();
    host.stop_on_borrow.panic_drop.store(true, Relaxed);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(stack.pop(&host, &mut budget, token).unwrap());
    }));
    drop(caught.unwrap_err());
    assert!(stack.is_empty());
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
    let fresh = ready(stack.push(&host, image)).unwrap();
    drop(stack.pop(&host, &mut budget, fresh).unwrap());
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Adapter provenance belongs to an installation, never to the bytecode.
/// Reject a module marked as an adapter or a generated import identity
/// that points at an adapter, including on restore.
#[test]
fn adapter_identity() {
    let host = Storage::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let script = code();
    let module = module();
    let eval = code_with_goal(Goal::Eval);
    for invalid in [&module, &eval] {
        assert!(AdapterSource::new(invalid).is_none());
    }
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    let adapter_tag = save(&programs, &budget).0.len();
    let adapter =
        ready(programs.retain_adapter(&host, &mut budget, AdapterSource::new(&script).unwrap()))
            .unwrap()
            .code();
    let source = ready(programs.retain(&host, &mut budget, &script)).unwrap();
    let module_tag = save(&programs, &budget).0.len();
    ready(programs.retain(&host, &mut budget, &module)).unwrap();
    let eval_tag = save(&programs, &budget).0.len();
    let copy = ready(eval.duplicate(&host, &mut budget)).unwrap();
    let inherited = ready(programs.adopt_from(&host, copy, Some(source))).unwrap();
    let (atoms, checkpoint) = save(&programs, &budget);
    let (restored, _) = restore(&host, &atoms, &checkpoint, &policy).unwrap();
    for table in [&programs, &restored] {
        assert!(table.is_adapter(adapter).unwrap());
        assert_eq!(table.source_of(adapter).unwrap(), None);
        assert!(!table.is_adapter(source).unwrap());
        assert_eq!(table.source_of(inherited).unwrap(), Some(source));
    }
    // An older realm cannot assert adapter authority, even on a valid script.
    let mut forged = atoms.clone();
    forged[0] = Atom::U32(32);
    let mut stream = Input(forged.iter());
    let (mut input, mut balance) =
        Decoder::realm(&host, &mut stream, &checkpoint, &policy).unwrap();
    assert!(matches!(
        ready(Programs::read_snapshot(&host, &mut balance, &mut input)),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
    assert_eq!(stream.0.as_slice(), &atoms[adapter_tag + 1..]);
    for (index, atom) in [
        (module_tag, atoms[adapter_tag]),
        (eval_tag + 1, Atom::U32(adapter.0)),
    ] {
        let mut invalid = atoms.clone();
        invalid[index] = atom;
        assert!(matches!(
            restore(&host, &invalid, &checkpoint, &policy),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
    }
}

/// A rejected retirement leaves the parked image and both charges intact.
#[test]
fn protected_callback_bank() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut stack = Pending::new();
    let eval = code_with_goal(Goal::Eval);
    let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
    let token = ready(stack.push(&host, image)).unwrap();
    let before = budget.used(Resource::MemoryBytes);
    let mut outer = budget.reserve(&host, live::MemoryBytes, 0).unwrap();
    outer
        .reclaim_storage::<Infallible>(before - eval.byte_len())
        .unwrap();
    assert!(matches!(
        stack.pop(&host, &mut outer, token),
        Err(Fault::InvalidState)
    ));
    outer.keep();
    assert!(!stack.is_empty());
    assert_eq!(budget.used(Resource::MemoryBytes), before);
}

/// A parent bank's destructor cannot authorize publishing the next callback.
#[test]
fn cancelled_callback_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Pending::new();
        let eval = code_with_goal(Goal::Eval);
        let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let parent = ready(stack.push(&host, image)).unwrap();
        let before = budget.used(Resource::MemoryBytes);
        let image = ready(eval.duplicate(&host, &mut budget)).unwrap();
        host.stop_on_borrow.cancel_drop.store(true, Relaxed);
        assert!(matches!(
            ready(stack.push(&host, image)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            before + size_of::<Row>()
        );
        host.stop_on_borrow.cancelled.store(false, Relaxed);
        assert!(matches!(
            stack.pop(&host, &mut budget, parent),
            Err(Fault::Cancelled)
        ));
    }
}

/// A code link made before the first allocation belongs to the table's payer.
#[test]
fn linked_empty_heap_keeps_its_payer() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut peer = Budget::new(&policy);
        let mut table = Programs::new();
        let mut heap = Heap::new();
        let code = ready(table.retain(&host, &mut budget, &module())).unwrap();
        table
            .install_module(&host, &mut budget, &mut heap, code)
            .unwrap();
        let billed = budget.used(Resource::MemoryBytes);
        let frame = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
        table.link_heap(&budget, &mut heap).unwrap();
        frame.keys().release(&mut budget, &mut heap).unwrap();
        ready(heap.collect(&host, &mut budget)).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), billed);
        let wrong = ready(heap.reserve(&host, &mut peer, 1, 0));
        let meta = ready(table.import_meta(&host, &mut budget, &mut heap, code));
        assert!(
            matches!(wrong, Err(Fault::InvalidState)),
            "{wrong:?} {meta:?}"
        );
        assert_eq!(peer.used(Resource::MemoryBytes), 0);
        assert_eq!(peer.used(Resource::Fuel), 0);
        meta.unwrap();
    }
}

/// Cancellation while lending the module must leave both destinations unbound.
#[test]
fn borrowing_a_module_cannot_pin_a_fresh_heap_after_cancellation() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let id = ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let mut heap = Heap::new();
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    host.stop_on_borrow.cancel_read.store(1, Relaxed);
    let result = programs.install_module(&host, &mut budget, &mut heap, id);
    assert!(!heap.has_programs());
    assert!(matches!(result, Err(Fault::Cancelled)));
    programs.check_module_heap(&Heap::new()).unwrap();
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::Modules), 1);
    host.stop_on_borrow.cancelled.store(false, Relaxed);
    assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    let mut next = Budget::new(&policy);
    let mut replacement = Programs::new();
    let code = ready(replacement.retain(&host, &mut next, &module())).unwrap();
    replacement
        .install_module(&host, &mut next, &mut heap, code)
        .unwrap();
}

/// Compaction must observe an interrupted read before any script is retired.
#[test]
fn stop_between_views_leaves_dead_scripts_funded() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut table = Programs::new();
        let image = code();
        let id = ready(table.retain(&host, &mut budget, &image)).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        let cancelled = || host.cancelled();
        let mut slots = [jillclimb_gc::GcSlot::default()];
        let mut gc =
            jillclimb_gc::Gc::new(&mut slots, [0, 0, 1, 0, 0, 0, 0, 0], &cancelled).unwrap();
        let trace = table.gc_roots(&mut gc).unwrap();
        gc.plan().unwrap();
        host.stop_on_borrow.cancel_read.store(1, Relaxed);
        host.stop_on_borrow.clear_on_write.store(true, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        host.stop_on_borrow.cancelled.store(false, Relaxed);
        assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
        assert!(host.stop_on_borrow.clear_on_write.load(Relaxed));
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(table.gc_len().unwrap(), 1);
        assert_eq!(table.borrowed(id).unwrap().source(), image.source());
    }
}

/// A failed collection cannot expose a different script at a former index.
#[test]
fn interrupted_compaction_retires_program_indices() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let first = code();
    let second = code_with_source(Goal::Script, include_str!("cases/replacement_arrow.raw.js"));
    let mut interrupted = false;
    for stop in 0.. {
        let host = Storage::default();
        let mut budget = Budget::new(&Policy::default());
        let mut table = Programs::new();
        for image in [&first, &first, &second, &first] {
            ready(table.retain(&host, &mut budget, image)).unwrap();
        }
        let bytes = budget.used(Resource::MemoryBytes);
        let polls = AtomicUsize::new(stop + 1);
        let cancelled = || polls.fetch_add(1, Relaxed) == stop;
        let mut slots = [GcSlot::default(); 4];
        let mut gc = Gc::new(&mut slots, [0, 0, 4, 0, 0, 0, 0, 0], &cancelled).unwrap();
        let trace = table.gc_roots(&mut gc).unwrap();
        for id in 1..4 {
            gc.index(Space::Program, id).unwrap();
        }
        while let Some((space, id)) = gc.pop().unwrap() {
            assert!(matches!(space, Space::Program));
            trace.visit(id, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        polls.store(0, Relaxed);
        match trace.compact(&mut gc, &mut budget) {
            Ok(()) => {
                assert!(interrupted);
                assert_eq!(table.borrowed(CodeId(1)).unwrap().source(), second.source());
                break;
            }
            Err(Fault::Cancelled) => {}
            unexpected => panic!("{unexpected:?}"),
        }
        if budget.used(Resource::MemoryBytes) == bytes {
            assert_eq!(table.borrowed(CodeId(1)).unwrap().source(), first.source());
            continue;
        }
        interrupted = true;
        assert!(matches!(
            table.borrowed(CodeId(1)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(table.gc_len(), Err(Fault::InvalidState)));
        assert!(matches!(table.registry(&budget), Err(Fault::InvalidState)));
        let mut stream = Stream::default();
        let mut encoder = Encoder::new(&host, &mut stream, &budget, 7).unwrap();
        assert!(matches!(
            table.write_snapshot(&mut encoder),
            Err(SnapshotError::Invalid)
        ));
        let charged = budget.used(Resource::MemoryBytes);
        assert!(matches!(
            ready(table.retain(&host, &mut budget, &first)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), charged);
    }
}

/// Equal-size retained images may have different source at the same table index.
#[test]
fn saved_programs_keep_their_payer() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut owner = Budget::new(&policy);
    let mut peer = Budget::new(&policy);
    let mut target = Programs::new();
    let mut other = Programs::new();
    let first = code();
    let second = code_with_source(Goal::Script, include_str!("cases/replacement_arrow.raw.js"));
    let id = ready(target.retain(&host, &mut owner, &first)).unwrap();
    assert_eq!(ready(other.retain(&host, &mut peer, &second)).unwrap(), id);
    assert_ne!(first.source(), second.source());
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &owner, 7).unwrap();
    assert!(matches!(
        other.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    target.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (restored, _) = restore(&host, &stream.0, &checkpoint, &policy).unwrap();
    assert_eq!(restored.borrowed(id).unwrap().source(), first.source());
}
