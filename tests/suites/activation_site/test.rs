//! Check suspension metadata directly against compiled function regions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, compile};
use jillclimb_activation_site::{Site, SuspendedAt, SyncReceiver, SyncResume, YieldSource, site};
use jillclimb_bytecode::{FunctionId, Instruction, Register, Target};
use jillclimb_cursor::{Cursor, FrameReturn, Receiver};
use jillclimb_heap::{GeneratorState, Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_programs::{CodeId, Programs};

#[derive(Default)]
struct Destinations {
    first: Option<Register>,
    varied: bool,
}

impl Destinations {
    fn record(&mut self, dst: Register) {
        self.varied |= *self.first.get_or_insert(dst) != dst;
    }
}

/// Each suspension binds to one retained function and one window size.
/// An identical code image at a different index cannot redirect the callee.
/// Only an async generator can await a return request at a yield.
#[test]
fn retained_sites() {
    for policy in [Policy::default(), Policy::permissive()] {
        check_sites(&policy);
    }
}

fn check_sites(policy: &Policy) {
    let code = run(compile(
        &Local,
        include_str!("cases/check_sites.js"),
        CompileOptions::default(),
        policy,
    ))
    .unwrap();
    let mut budget = Budget::new(policy);
    let mut programs = Programs::new();
    let id = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let other = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let mut heap = Heap::new();
    run(heap.reserve(&Local, &mut budget, 4, 0)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut observed = [false; 7];
    let mut body = Destinations::default();
    let mut returns = Destinations::default();
    for i in 0..3 {
        let callee = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Function {
                    home: None,
                    program: id.0,
                    function: i,
                    environment: 0,
                },
                None,
            )
            .unwrap();
        let function = FunctionId(i);
        let info = code.function(function).unwrap();
        let registers = usize::try_from(info.registers).unwrap();
        let bounds = code.bounds(Some(function)).unwrap();
        for pc in bounds.start.0..bounds.end.0 {
            let cursor = Cursor {
                callee: Some(callee),
                code: Some(id),
                function: Some(function),
                pc: Target(pc),
                ..Cursor::script()
            };
            let seen = site(&heap, &programs, cursor, registers);
            let instruction = code.instruction(cursor.pc).unwrap();
            if !matches!(
                instruction,
                Instruction::GeneratorStart
                    | Instruction::Await { .. }
                    | Instruction::Yield { .. }
                    | Instruction::YieldResult { .. }
            ) {
                assert!(matches!(seen, Err(Fault::InvalidState)));
                continue;
            }
            let kind = seen.unwrap();
            observed[category(kind)] = true;
            let returning = check_await(
                kind,
                instruction,
                info.kind.is_async() && info.kind.is_generator(),
            );
            match returning {
                Some((dst, None)) => body.record(dst),
                Some((dst, Some(_))) => returns.record(dst),
                None => {}
            }
            let start = kind.sync_resume(SuspendedAt::Start);
            let yielded = kind.sync_resume(SuspendedAt::Yield);
            if info.kind.is_async() {
                assert_eq!((start, yielded), (None, None));
            } else {
                match instruction {
                    Instruction::GeneratorStart => {
                        assert_eq!((start, yielded), (Some(SyncResume::Start), None));
                    }
                    Instruction::Yield { dst, returned, .. }
                    | Instruction::YieldResult { dst, returned, .. } => {
                        assert_eq!(start, None);
                        assert_eq!(yielded, Some(SyncResume::Yield { dst, returned }));
                    }
                    _ => panic!("unexpected synchronous site"),
                }
            }
            let reject = |invalid| {
                assert!(matches!(
                    site(&heap, &programs, invalid, registers),
                    Err(Fault::InvalidState)
                ));
            };
            for callee in [None, Some(object)] {
                reject(Cursor { callee, ..cursor });
            }
            reject(Cursor {
                returns: FrameReturn::Construct(Receiver::Base(object), None),
                ..cursor
            });
            for code in [None, Some(CodeId(u32::MAX)), Some(other)] {
                reject(Cursor { code, ..cursor });
            }
            for function in [
                None,
                Some(FunctionId(u32::MAX)),
                Some(FunctionId((i + 1) % 3)),
            ] {
                reject(Cursor { function, ..cursor });
            }
            for pc in [bounds.end, Target(0)] {
                reject(Cursor { pc, ..cursor });
            }
            assert!(matches!(
                site(&heap, &programs, cursor, registers + 1),
                Err(Fault::InvalidState)
            ));
        }
    }
    assert_eq!(observed, [true; 7]);
    // A live left operand keeps a constant destination from passing either check.
    assert!(body.varied);
    assert!(returns.varied);
}

fn check_await(
    kind: Site,
    instruction: Instruction,
    async_generator: bool,
) -> Option<(Register, Option<Target>)> {
    let waiting = kind.generator_await(false);
    let returning = kind.generator_await(true);
    match instruction {
        Instruction::Await { dst, .. } if async_generator => {
            assert_eq!(waiting, Some((dst, None)));
            assert_eq!(returning, waiting);
        }
        Instruction::Yield { dst, returned, .. } if async_generator => {
            assert_eq!(waiting, None);
            assert_eq!(returning, Some((dst, Some(returned))));
        }
        _ => assert_eq!((waiting, returning), (None, None)),
    }
    returning
}

const fn category(kind: Site) -> usize {
    match kind {
        Site::Start {
            asynchronous: false,
        } => 0,
        Site::Start { asynchronous: true } => 1,
        Site::Yield {
            src: YieldSource::Value(_),
            ..
        } => 2,
        Site::Yield {
            src: YieldSource::IteratorResult(_),
            ..
        } => 3,
        Site::AsyncYield { .. } => 4,
        Site::Await {
            generator: false, ..
        } => 5,
        Site::Await {
            generator: true, ..
        } => 6,
    }
}

/// Only suspended states have a continuation, and executing receivers fail validation.
#[test]
fn sync_receiver() {
    for (state, receiver) in [
        (GeneratorState::Executing, None),
        (GeneratorState::Completed, Some(SyncReceiver::Completed)),
        (
            GeneratorState::SuspendedStart,
            Some(SyncReceiver::Suspended(SuspendedAt::Start)),
        ),
        (
            GeneratorState::SuspendedYield,
            Some(SyncReceiver::Suspended(SuspendedAt::Yield)),
        ),
    ] {
        assert_eq!(SyncReceiver::from_state(state), receiver);
    }
}
