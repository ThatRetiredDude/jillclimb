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
    Builder, CodeHost, CompileOptions, Constant, Declaration, Function, FunctionId, FunctionKind,
    Goal, Instruction, Layout, ModuleEntry, ModuleEntryId, Program, Register, Sections, Target,
    Text,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_programs::{CodeId, Load, Pending, ProgramHost, ProgramSlot, Programs};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, LayoutError, MigrationError, MigrationIssue, Reader,
    Section, SnapshotError, SnapshotOrigin, SnapshotRecordError, Store, Writer, WriterLayout,
};
use jillclimb_value::{ObjectId, StringId, Value};

#[derive(Default)]
struct Storage {
    code: Mutex<Mode>,
    skip_code: AtomicUsize,
    slots: Mutex<Mode>,
    short_code: Arc<AtomicBool>,
    short_slots: Arc<AtomicBool>,
    cancel_after: Mutex<Option<usize>>,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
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
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        Mode::Success.allocate(count).await
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = View<u8>;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        Mode::Success.allocate(count).await
    }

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
        ))
    }
}

impl ProgramHost for Storage {
    type ProgramBuffer = View<ProgramSlot<View<u8>>>;

    async fn program_buffer(&self, size: usize) -> Result<Self::ProgramBuffer, Self::Error> {
        let mode = *self.slots.lock().unwrap();
        Ok(View(
            mode.allocate(size).await?,
            Arc::clone(&self.short_slots),
        ))
    }
}

struct View<T>(Vec<T>, Arc<AtomicBool>);

impl<T> View<T> {
    fn len(&self) -> usize {
        self.0
            .len()
            .saturating_sub(usize::from(self.1.load(Relaxed)))
    }
}

impl<T> AsRef<[T]> for View<T> {
    fn as_ref(&self) -> &[T] {
        &self.0[..self.len()]
    }
}

impl<T> AsMut<[T]> for View<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let len = self.len();
        &mut self.0[..len]
    }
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
        "()=>{}",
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
            programs.import_meta(CodeId(1)),
            Err(Fault::Capacity)
        ));
        assert!(matches!(
            ready(programs.retain(&host, &mut budget, &module)),
            Err(Fault::Capacity)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), used);
        assert_eq!(budget.used(Resource::Modules), 1);
        assert_eq!(budget.used(Resource::HostOperations), 0);
        host.short_slots.store(false, Relaxed);
        assert_eq!(*programs.import_meta(CodeId(1)).unwrap(), None);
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
                assert_eq!(budget.used(Resource::HostOperations), 0);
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
        assert_eq!(budget.used(Resource::HostOperations), 0);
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
        assert_eq!(budget.used(Resource::HostOperations), 0);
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
    let guard = budget.reserve(&host, Resource::MemoryBytes, size).unwrap();
    let id = ready(programs.adopt(&host, code, guard)).unwrap();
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
    for (resource, size) in [
        (Resource::MemoryBytes, code().byte_len() - 1),
        (Resource::MemoryBytes, code().byte_len() + 1),
        (Resource::Frames, code().byte_len()),
    ] {
        let mut budget = Budget::new(&policy);
        let guard = budget.reserve(&host, resource, size).unwrap();
        assert!(matches!(
            ready(programs.adopt(&host, code(), guard)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(resource), 0);
    }
    policy.set(Resource::VerifyWork, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    let guard = budget
        .reserve(&host, Resource::MemoryBytes, code().byte_len())
        .unwrap();
    assert!(matches!(
        ready(programs.adopt(&host, code(), guard)),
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
) -> Result<(Programs<Storage>, Budget), SnapshotError<TryReserveError, Infallible>> {
    let mut input = Input(atoms.iter());
    let (mut decoder, mut budget) = if checkpoint.origin().writer().is_some() {
        Decoder::realm(host, &mut input, checkpoint, policy)?
    } else {
        Decoder::new(host, &mut input, checkpoint, policy, 7)?
    };
    let result = ready(Programs::read_snapshot(host, &mut budget, &mut decoder));
    assert_eq!(budget.used(Resource::HostOperations), 0);
    if result.is_err() {
        assert_eq!(budget.used(Resource::Modules), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    let programs = result?;
    decoder.reconcile(&budget)?;
    decoder.finish()?;
    Ok((programs, budget))
}

// Hand-authored program sections for testing crossings and forged records.
// Both small programs below use only v2 records with unchanged verifier cost.
// The mock producer uses a narrower program slot than the receiving host.
fn old_section(
    host: &Storage,
    policy: &Policy,
    writer: u16,
    version: u32,
    goal: Goal,
) -> (Vec<Atom>, Checkpoint) {
    let origin = SnapshotOrigin::historical(writer).unwrap();
    let code = if goal == Goal::Module {
        module()
    } else {
        code_with_goal(goal)
    };
    let width = if writer < 800 { 112 } else { 120 };
    let mut widths = WriterLayout::empty();
    widths.set(Store::Programs, width);
    let mut budget = Budget::new(policy);
    budget
        .charge(host, Resource::MemoryBytes, width + code.byte_len())
        .unwrap();
    budget.charge(host, Resource::Fuel, 18).unwrap();
    if writer >= 432 && goal == Goal::Module {
        budget.charge(host, Resource::Modules, 1).unwrap();
    }
    let mut stream = Stream::default();
    let mut encoder = Encoder::new(host, &mut stream, &budget, origin.version().number()).unwrap();
    encoder.u32(1).unwrap();
    encoder.u32(1).unwrap();
    code.write_snapshot(&mut encoder).unwrap();
    if writer >= 800 && goal == Goal::Module {
        encoder.flag(true).unwrap();
        encoder.u32(42).unwrap();
    }
    let receipt = encoder.finish().unwrap();
    let checkpoint =
        Checkpoint::from_historical_parts(host, &budget, receipt.bytes(), origin, widths).unwrap();
    stream.0[3] = Atom::U32(version);
    (stream.0, checkpoint)
}

/// Upgrade the actual program-table boundaries independently of nested
/// code versions. Re-export preserves metadata and spent fuel.
#[test]
fn old_program_sections() {
    let host = Storage::default();
    let id = CodeId(0);
    for policy in [Policy::default(), Policy::permissive()] {
        for (writer, version, goal) in [
            (314, 2, Goal::Script),
            (370, 2, Goal::Eval),
            (431, 2, Goal::Script),
            (432, 2, Goal::Module),
            (799, 7, Goal::Module),
            (800, 7, Goal::Module),
            (1306, 13, Goal::Eval),
            (1325, 13, Goal::Module),
        ] {
            let (atoms, checkpoint) = old_section(&host, &policy, writer, version, goal);
            let (table, budget) = restore(&host, &atoms, &checkpoint, &policy).unwrap();
            let (current, receipt) = save(&table, &budget);
            assert_eq!(receipt.origin(), SnapshotOrigin::CURRENT);
            let again = restore(&host, &current, &receipt, &policy).unwrap();
            for (mut table, budget) in [(table, budget), again] {
                // Detached historical code never acquires a loader identity,
                // including after a second export in the current format.
                assert_eq!(table.source_of(id).unwrap(), None);
                let code = table.borrowed(id).unwrap();
                assert_eq!(code.options().goal, goal);
                assert_eq!(budget.used(Resource::Fuel), 18);
                assert_eq!(
                    budget.used(Resource::Modules),
                    usize::from(goal == Goal::Module)
                );
                assert_eq!(
                    budget.used(Resource::MemoryBytes),
                    size_of::<ProgramSlot<View<u8>>>() + code.byte_len()
                );
                if goal == Goal::Module {
                    assert_eq!(code.sections().module_entries, 2);
                    assert!(table.module(id).unwrap().result.is_none());
                    let meta = *table.import_meta(id).unwrap();
                    assert_eq!(meta, (writer >= 800).then_some(ObjectId::new(42)));
                }
            }
        }
    }
}

/// Historical claims cannot activate newer goals, count unrecorded modules
/// or select a different code writer. Failure releases the private table.
#[test]
fn forged_old_sections() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let (atoms, saved) = old_section(&host, &policy, 369, 2, Goal::Eval);
        assert_eq!(
            restore(&host, &atoms, &saved, &policy).err().unwrap(),
            SnapshotError::CodeMigration(
                jillclimb_bytecode::CodeStep::References
                    .incompatible(jillclimb_bytecode::CodeRecord::Goal)
            )
        );
        let (atoms, saved) = old_section(&host, &policy, 431, 2, Goal::Module);
        assert_eq!(
            restore(&host, &atoms, &saved, &policy).err().unwrap(),
            SnapshotError::Migration(MigrationError::Record {
                section: Section::Programs,
                at: 432,
                issue: MigrationIssue::WriterMismatch,
            })
        );
        let (mut atoms, saved) = old_section(&host, &policy, 432, 2, Goal::Module);
        atoms[3] = Atom::U32(3);
        assert_eq!(
            restore(&host, &atoms, &saved, &policy).err().unwrap(),
            SnapshotError::CodeMigration(jillclimb_bytecode::CodeMigrationError::WriterMismatch)
        );
        atoms[3] = Atom::U32(2);
        let missing = Checkpoint::from_historical_parts(
            &host,
            saved.budget(),
            saved.bytes(),
            saved.origin(),
            WriterLayout::empty(),
        )
        .unwrap();
        *host.slots.lock().unwrap() = Mode::Refuse;
        assert_eq!(
            restore(&host, &atoms, &missing, &policy).err().unwrap(),
            SnapshotError::Migration(MigrationError::Layout {
                at: 432,
                cause: LayoutError::MissingWidth(Store::Programs)
            })
        );
        *host.slots.lock().unwrap() = Mode::Success;
        restore(&host, &atoms, &saved, &policy).unwrap();
    }
}

/// Both ceilings include the real upgrade cost. Dropping a suspended
/// nested allocation releases the table, module and host operation.
#[test]
fn historical_table_limits_and_drop() {
    let host = Storage::default();
    let code = module();
    for policy in [Policy::default(), Policy::permissive()] {
        let (atoms, saved) = old_section(&host, &policy, 799, 7, Goal::Module);
        let path = jillclimb_bytecode::CodeUpgrade::image(7).unwrap();
        // Header, one constant, two module entries and an instruction.
        // The 13→15 transition also inspects all instruction roles.
        let verify = code.verify_work() + 5 * path.steps().len() + 6;
        let mut realm_edges = 0;
        let mut version = saved.origin().version();
        while let Some(next) = version.next() {
            realm_edges += 1;
            version = next;
        }
        // Two local slot upgrades, one capacity unit and three ledger
        // operations (table, packed bytes and final reconciliation).
        let traversal = atoms.len() + code.source_len() + verify + realm_edges + 2 + 1 + 3;
        for (resource, required) in [
            (Resource::Modules, 1),
            (
                Resource::MemoryBytes,
                size_of::<ProgramSlot<View<u8>>>() + code.byte_len(),
            ),
            (Resource::VerifyWork, verify),
            (Resource::SnapshotWork, traversal),
        ] {
            for quota in [0, required - 1, required, required + 1] {
                let mut ceiling = policy.clone();
                ceiling.set(resource, Limit::Finite(quota));
                let result = restore(&host, &atoms, &saved, &ceiling);
                if quota < required {
                    assert_eq!(
                        result.err().unwrap(),
                        SnapshotError::Fault(Fault::Exhausted(resource))
                    );
                } else {
                    let (_, restored) = result.unwrap();
                    assert_eq!(restored.used(Resource::Fuel), 18);
                }
            }
        }
        *host.code.lock().unwrap() = Mode::Pending;
        let mut input = Input(atoms.iter());
        let (mut decoder, mut budget) = Decoder::realm(&host, &mut input, &saved, &policy).unwrap();
        {
            let pending = pin!(Programs::read_snapshot(&host, &mut budget, &mut decoder));
            assert!(
                pending
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        for resource in [
            Resource::Modules,
            Resource::MemoryBytes,
            Resource::HostOperations,
        ] {
            assert_eq!(budget.used(resource), 0);
        }
        assert_eq!(budget.used(Resource::Fuel), 18);
        *host.code.lock().unwrap() = Mode::Success;
        restore(&host, &atoms, &saved, &policy).unwrap();
    }
}

fn module() -> Program<View<u8>> {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let source = format!("/*{}🪶*/ export var x;", " ".repeat(1021));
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
        "new.target",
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
    let id = ready(programs.adopt(&host, program, memory)).unwrap();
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
        let (copy, guard) = ready(script.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(programs.adopt(&host, copy, guard)).unwrap();
        let second = ready(programs.retain(&host, &mut budget, &script)).unwrap();
        let module = ready(programs.retain(&host, &mut budget, &module())).unwrap();
        assert_ne!(first, second);
        let (atoms, saved) = save(&programs, &budget);
        let (restored, _) = restore(&host, &atoms, &saved, &policy).unwrap();
        for table in [&programs, &restored] {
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
        let (code, memory) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let child = ready(programs.adopt_from(&host, code, memory, Some(module))).unwrap();
        let (code, memory) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(programs.adopt(&host, code, memory)).unwrap();
        let (code, memory) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let unassociated = ready(programs.adopt_from(&host, code, memory, Some(detached))).unwrap();
        let offset = save(&programs, &budget).0.len();
        let (code, memory) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let nested = ready(programs.adopt_from(&host, code, memory, Some(child))).unwrap();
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
            .reserve(&host, Resource::MemoryBytes, code.byte_len())
            .unwrap();
        assert!(matches!(
            ready(programs.adopt_from(&host, code, memory, Some(caller))),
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
            assert_eq!(
                programs.loaded(&host, b, first, specifier).unwrap(),
                Some(Load {
                    code: good,
                    result: Ok(namespace)
                })
            );
            assert_eq!(
                programs.loaded(&host, b, second, specifier).unwrap(),
                Some(Load {
                    code: bad,
                    result: Err(reason)
                })
            );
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
        let (code, guard) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let child = ready(table.adopt_from(&host, code, guard, Some(source))).unwrap();
        let (code, guard) = ready(eval.duplicate(&host, &mut budget)).unwrap();
        let detached = ready(table.adopt(&host, code, guard)).unwrap();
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
            (last, Atom::U8(2)),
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
            restored.check_loads(&mut input, |_, load| Ok(load.result.is_err())),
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

/// A tighter policy applies independently to every code image. Snapshot
/// verification consumes its own bounded work and preserves spent fuel.
#[test]
fn snapshot_limits() {
    let host = Storage::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let code = code();
    for _ in 0..2 {
        ready(programs.retain(&host, &mut budget, &code)).unwrap();
    }
    let (atoms, saved) = save(&programs, &budget);
    for (resource, limit) in [
        (Resource::VerifyWork, code.verify_work()),
        (Resource::BytecodeBytes, code.byte_len()),
        (Resource::ImportBytes, code.byte_len()),
        (Resource::SourceBytes, code.source_len()),
        (Resource::MemoryBytes, budget.used(Resource::MemoryBytes)),
        (Resource::Fuel, budget.used(Resource::Fuel)),
        (Resource::SnapshotBytes, saved.bytes()),
        (
            Resource::SnapshotWork,
            atoms.len() + 2 * (1 + code.verify_work() + code.source_len()),
        ),
        (Resource::HostOperations, 1),
    ] {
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
            assert_eq!(balance.used(Resource::HostOperations), 0);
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
        .reserve(&host, Resource::MemoryBytes, code.byte_len())
        .unwrap();
    assert!(matches!(
        ready(programs.adopt(&host, code, guard)),
        Err(Fault::Host(_))
    ));
    assert_eq!(budget.used(Resource::Modules), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    *host.slots.lock().unwrap() = Mode::Success;
    ready(programs.retain(&host, &mut budget, &module())).unwrap();
    let code = module();
    let guard = budget
        .reserve(&host, Resource::MemoryBytes, code.byte_len())
        .unwrap();
    ready(programs.adopt(&host, code, guard)).unwrap();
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
        let (wrong, memory) = ready(script.duplicate(&host, &mut budget)).unwrap();
        assert!(matches!(
            ready(pending.push(&host, wrong, memory)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let mut tokens = Vec::new();
        for _ in 0..12 {
            let (copy, memory) = ready(original.duplicate(&host, &mut budget)).unwrap();
            tokens.push(ready(pending.push(&host, copy, memory)).unwrap());
        }
        let before = budget.used(Resource::MemoryBytes);
        {
            let mut memory = budget.reserve(&host, Resource::MemoryBytes, 0).unwrap();
            assert!(matches!(
                pending.pop(&host, &mut memory, tokens[0]),
                Err(Fault::InvalidState)
            ));
            assert_eq!(memory.storage_bytes(), Some(0));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        while let Some(token) = tokens.pop() {
            let mut memory = budget.reserve(&host, Resource::MemoryBytes, 0).unwrap();
            let copy = pending.pop(&host, &mut memory, token).unwrap();
            assert_eq!(copy.source(), original.source());
            assert_eq!(memory.storage_bytes(), Some(copy.byte_len()));
            if tokens.is_empty() {
                assert_eq!(memory.used(Resource::MemoryBytes), copy.byte_len());
                assert!(pending.is_empty());
                let id = ready(table.adopt(&host, copy, memory)).unwrap();
                assert_eq!(id, CodeId(0));
            }
        }
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            original.byte_len() + size_of::<ProgramSlot<View<u8>>>()
        );
    }
}

/// Failed growth and abandoned requests leave the prefix and its charge
/// intact under either preset. A later successful push may reuse the ID.
#[test]
fn pending_growth_faults() {
    let original = code_with_goal(Goal::Eval);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut pending = Pending::new();
        let (copy, memory) = ready(original.duplicate(&host, &mut budget)).unwrap();
        let token = ready(pending.push(&host, copy, memory)).unwrap();
        let before = budget.used(Resource::MemoryBytes);
        for mode in [Mode::Refuse, Mode::Short, Mode::Long, Mode::Pending] {
            *host.slots.lock().unwrap() = mode;
            let (copy, memory) = ready(original.duplicate(&host, &mut budget)).unwrap();
            {
                let mut task = pin!(pending.push(&host, copy, memory));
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
        let (copy, memory) = ready(original.duplicate(&host, &mut budget)).unwrap();
        let second = ready(pending.push(&host, copy, memory)).unwrap();
        for token in [second, token] {
            let mut memory = budget.reserve(&host, Resource::MemoryBytes, 0).unwrap();
            drop(pending.pop(&host, &mut memory, token).unwrap());
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert!(pending.is_empty());
    }
}

/// Treating a modern prefix as old code must fail before the image
/// request. A wrong old layout cannot consume it or reserve a slot.
#[test]
fn historical_origin_cannot_consume_current_slot_tags() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut atoms, saved) = old_section(&host, &policy, 1325, 13, Goal::Script);
        *host.code.lock().unwrap() = Mode::Refuse;
        atoms[3] = Atom::U8(0);
        assert_eq!(
            restore(&host, &atoms, &saved, &policy).err().unwrap(),
            SnapshotError::Record(SnapshotRecordError::FieldType)
        );
        atoms[3] = Atom::U32(jillclimb_bytecode::BYTECODE_VERSION);
        assert_eq!(
            restore(&host, &atoms, &saved, &policy).err().unwrap(),
            SnapshotError::CodeMigration(jillclimb_bytecode::CodeMigrationError::WriterMismatch)
        );
        *host.code.lock().unwrap() = Mode::Success;
        atoms[3] = Atom::U32(13);
        let (table, _) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(table.source_of(CodeId(0)).unwrap(), None);
    }
}

/// A supported standalone version cannot select a different writer in
/// a current realm. A late mismatch releases all earlier reservations.
#[test]
fn retained_versions_require_the_checkpoint_writer() {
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
        atoms[second] = Atom::U32(12);
        host.skip_code.store(1, Relaxed);
        *host.code.lock().unwrap() = Mode::Refuse;
        assert!(matches!(
            restore(&host, &atoms, &saved, &policy),
            Err(SnapshotError::CodeMigration(
                jillclimb_bytecode::CodeMigrationError::WriterMismatch
            ))
        ));
        assert_eq!(host.skip_code.load(Relaxed), 0);
        atoms[second] = Atom::U32(jillclimb_bytecode::BYTECODE_VERSION);
        *host.code.lock().unwrap() = Mode::default();
        let (_, restored) = restore(&host, &atoms, &saved, &policy).unwrap();
        assert_eq!(
            restored.used(Resource::MemoryBytes),
            budget.used(Resource::MemoryBytes)
        );
    }
}
