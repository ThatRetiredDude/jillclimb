#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    Builder, CompileOptions, Function, FunctionId, FunctionKind, ImageHost, Instruction, Layout,
    Program, Register, Sections, Target, VerificationHost,
};
use jillclimb_handler::{FrameSite, Handler};
use jillclimb_policy::{Budget, Cancellation, Host, Limit, Policy, Resource, Stop};

const FIRST: Register = Register(0);
const SECOND: Register = Register(1);
const ACTIVE: Storage = Storage { cancelled: false };

struct Storage {
    cancelled: bool,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

impl jillclimb_bytecode::PatternHost for Storage {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(rows)
    }
}

impl ImageHost for Storage {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, bytes: usize) -> Result<Vec<u8>, Self::Error> {
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(bytes)?;
        buffer.resize(bytes, 0);
        Ok(buffer)
    }
}

impl VerificationHost for Storage {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(rows)
    }
}

fn nested() -> Program<Vec<u8>> {
    let layout = Layout {
        instructions: 8,
        registers: 2,
        constants: 0,
    };
    let mut budget = Budget::new(&Policy::default());
    let sections = Sections {
        functions: 1,
        ..Sections::default()
    };
    let future = Builder::with_sections(
        &ACTIVE,
        &mut budget,
        "",
        CompileOptions::default(),
        layout,
        sections,
    );
    let Poll::Ready(Ok((mut builder, mut memory))) =
        pin!(future).poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("expected immediate code storage");
    };
    for instruction in [
        Instruction::Handler {
            target: Target(6),
            dst: FIRST,
            scopes: 0,
        },
        Instruction::EnterScope,
        Instruction::Handler {
            target: Target(4),
            dst: SECOND,
            scopes: 1,
        },
        Instruction::Throw { src: FIRST },
        Instruction::Throw { src: SECOND },
        Instruction::LeaveScope,
        Instruction::Return { src: FIRST },
    ] {
        builder.emit(instruction).unwrap();
    }
    builder
        .function(Function {
            entry: Target(7),
            registers: 1,
            kind: FunctionKind::Normal,
            strict: true,
            name: None,
            length: 0,
            source_start: 0,
            source_end: 0,
        })
        .unwrap();
    builder.emit(Instruction::Return { src: FIRST }).unwrap();
    let future = builder.finish(&ACTIVE, &mut memory);
    let Poll::Ready(Ok(program)) = pin!(future).poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("expected immediate verification storage");
    };
    program
}

/// A rethrow at catch entry belongs to the outer region.
/// An instruction outside this frame cannot provide a handler.
#[test]
fn nearest_region() {
    let image = nested();
    let program = image.borrowed().unwrap();
    let mut budget = Budget::new(&Policy::default());
    let mut find = |at| FrameSite::new(&program, None, Target(at))?.handler(&ACTIVE, &mut budget);
    assert_eq!(
        find(3).unwrap(),
        Some(Handler {
            target: Target(4),
            dst: SECOND,
            scopes: 1
        })
    );
    assert_eq!(
        find(4).unwrap(),
        Some(Handler {
            target: Target(6),
            dst: FIRST,
            scopes: 0
        })
    );
    assert_eq!(find(6).unwrap(), None);
    assert_eq!(find(7), Err(Stop::InvalidState));
    let function = Some(FunctionId(0));
    assert!(matches!(
        FrameSite::new(&program, function, Target(4)),
        Err(Stop::InvalidState)
    ));
    let entry = FrameSite::new(&program, function, Target(7)).unwrap();
    assert_eq!(entry.handler(&ACTIVE, &mut budget), Ok(None));
    let absent = Some(FunctionId(1));
    assert!(matches!(
        FrameSite::new(&program, absent, Target(3)),
        Err(Stop::InvalidState)
    ));
}

/// Looking past an expired region charges every inspected instruction.
/// Exhaustion is terminal even when a valid guest handler exists.
#[test]
fn fuel() {
    let image = nested();
    let program = image.borrowed().unwrap();
    let mut policy = Policy::permissive();
    for fuel in [0, 3, 4] {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let result = FrameSite::new(&program, None, Target(4))
            .unwrap()
            .handler(&ACTIVE, &mut budget);
        if fuel == 4 {
            assert_eq!(result.unwrap().unwrap().target, Target(6));
        } else {
            assert_eq!(result, Err(Stop::Exhausted(Resource::Fuel)));
        }
        assert_eq!(budget.used(Resource::Fuel), fuel);
    }
}

/// Looking up an instruction with no possible handler costs no scan fuel
/// and still honors cancellation.
#[test]
fn empty_search() {
    let image = nested();
    let program = image.borrowed().unwrap();
    for at in [Target(0), Target(6)] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        let site = FrameSite::new(&program, None, at).unwrap();
        let result = site.handler(&ACTIVE, &mut budget);
        assert_eq!(result.unwrap(), None);
        let host = Storage { cancelled: true };
        let result = site.handler(&host, &mut budget);
        assert_eq!(result, Err(Stop::Cancelled));
    }
}

/// Searching past an expired inner handler needs only a cancellation
/// signal. A stop during the search cannot be cleared by a later signal.
#[test]
fn cancellation_during_search() {
    struct Signal(AtomicUsize);

    impl Cancellation for Signal {
        fn is_cancelled(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed) == 3
        }
    }

    let image = nested();
    let program = image.borrowed().unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let signal = Signal(AtomicUsize::new(0));
        let mut budget = Budget::new(&policy);
        for _ in 0..2 {
            let result = FrameSite::new(&program, None, Target(4))
                .unwrap()
                .handler(&signal, &mut budget);
            assert_eq!(result, Err(Stop::Cancelled));
            assert_eq!(budget.used(Resource::Fuel), 2);
            assert_eq!(signal.0.load(Ordering::Relaxed), 4);
        }
    }
}
