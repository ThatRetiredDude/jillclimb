#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::{Future, pending};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{
    Builder, CodeHost, CompileOptions, Function, FunctionKind, Instruction, Layout, Program,
    Register, Sections, Target,
};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use programs::{CodeId, ProgramHost, ProgramSlot, Programs};

#[derive(Default)]
struct Storage {
    code: Cell<Mode>,
    slots: Cell<Mode>,
    cancel_after: Cell<Option<usize>>,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        if let Some(left) = self.cancel_after.get() {
            self.cancel_after.set(Some(left.saturating_sub(1)));
            left == 0
        } else {
            false
        }
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, size: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        self.code.get().allocate(size).await
    }
}

impl ProgramHost for Storage {
    type ProgramBuffer = Vec<ProgramSlot<Vec<u8>>>;

    async fn program_buffer(&self, size: usize) -> Result<Self::ProgramBuffer, Self::Error> {
        self.slots.get().allocate(size).await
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

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("unexpected suspension"),
    }
}

fn code() -> Program<Vec<u8>> {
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
        CompileOptions::default(),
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
    builder.finish(&host, &mut memory).unwrap()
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
        7 * size + 8 * size_of::<ProgramSlot<Vec<u8>>>()
    );
    for id in 0..7 {
        assert_eq!(programs.get(CodeId(id)).unwrap().source(), Some("()=>{}"));
        assert!(programs.valid_function(id, 0));
        assert!(!programs.valid_function(id, 1));
    }
    assert!(!programs.valid_function(7, 0));
    assert!(programs.get(CodeId(u32::MAX)).is_none());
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
                injection.set(mode);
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
                assert!(programs.valid_function(0, 0));
                assert!(programs.get(CodeId(1)).is_none());
            }
            injection.set(Mode::Success);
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
        host.cancel_after.set(Some(poll));
        let result = ready(programs.retain(&host, &mut budget, &program));
        if result.is_ok() {
            return;
        }
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert!(budget.used(Resource::Fuel) >= fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::HostOperations), 0);
        for id in 0..4 {
            assert!(programs.valid_function(id, 0));
        }
        assert!(programs.get(CodeId(4)).is_none());
    }
    panic!("never reached the commit point");
}

/// Simultaneous old and new buffers count toward peak memory. Optional
/// spare capacity yields to an exact fit.
#[test]
fn peak() {
    let program = code();
    let host = Storage::default();
    let slot = size_of::<ProgramSlot<Vec<u8>>>();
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
            assert!(programs.get(CodeId(2)).is_none());
        }
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

/// Adopting owned code charges its bytes once and never requests another copy.
#[test]
fn owned_code() {
    let host = Storage::default();
    host.code.set(Mode::Refuse);
    let mut programs = Programs::new();
    let code = code();
    let size = code.byte_len();
    let mut budget = Budget::new(&Policy::default());
    let guard = budget.reserve(&host, Resource::MemoryBytes, size).unwrap();
    let id = ready(programs.adopt(&host, code, guard)).unwrap();
    assert!(programs.valid_function(id.0, 0));
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        size + size_of::<ProgramSlot<Vec<u8>>>()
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
    assert!(programs.get(CodeId(0)).is_none());
}
