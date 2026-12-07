//! Check suspension metadata directly against compiled function regions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_activation_site::{Site, SyncResume, YieldSource, site};
use jillclimb_bytecode::{FunctionId, Instruction, Target};
use jillclimb_cursor::{Cursor, Receiver};
use jillclimb_heap::{GeneratorState, Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, compile};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_programs::{CodeId, Programs};

/// Each suspension binds to one retained function and one window size.
/// An identical code image at a different index cannot redirect the callee.
/// Only an async generator can await a return request at a yield.
#[test]
fn retained_sites() {
    let policy = Policy::default();
    let code = run(compile(
        &Local,
        "function* s(x){yield 1; yield* x}
        async function f(x){await x} async function* g(x){yield 0; await x; yield 2}",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let id = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let other = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let mut heap = Heap::new();
    run(heap.reserve(&Local, &mut budget, 4, 0)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut observed = [false; 7];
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
            check_await(
                kind,
                instruction,
                info.kind.is_async() && info.kind.is_generator(),
            );
            let start = kind.sync_resume(GeneratorState::SuspendedStart);
            let yielded = kind.sync_resume(GeneratorState::SuspendedYield);
            assert_eq!(kind.sync_resume(GeneratorState::Executing), None);
            assert_eq!(kind.sync_resume(GeneratorState::Completed), None);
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
            for invalid in [
                Cursor {
                    callee: None,
                    ..cursor
                },
                Cursor {
                    callee: Some(object),
                    ..cursor
                },
                Cursor {
                    construct: Some(Receiver::Base(object)),
                    ..cursor
                },
                Cursor {
                    code: None,
                    ..cursor
                },
                Cursor {
                    code: Some(CodeId(u32::MAX)),
                    ..cursor
                },
                Cursor {
                    function: None,
                    ..cursor
                },
                Cursor {
                    function: Some(FunctionId(u32::MAX)),
                    ..cursor
                },
                Cursor {
                    code: Some(other),
                    ..cursor
                },
                Cursor {
                    pc: bounds.end,
                    ..cursor
                },
                Cursor {
                    pc: Target(0),
                    ..cursor
                },
                Cursor {
                    function: Some(FunctionId((i + 1) % 3)),
                    ..cursor
                },
            ] {
                assert!(matches!(
                    site(&heap, &programs, invalid, registers),
                    Err(Fault::InvalidState)
                ));
            }
            assert!(matches!(
                site(&heap, &programs, cursor, registers + 1),
                Err(Fault::InvalidState)
            ));
        }
    }
    assert_eq!(observed, [true; 7]);
}

fn check_await(kind: Site, instruction: Instruction, async_generator: bool) {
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
}

const fn category(kind: Site) -> usize {
    match kind {
        Site::Start {
            asynchronous: false,
        } => 0,
        Site::Start { asynchronous: true } => 1,
        Site::Yield {
            asynchronous: false,
            src: YieldSource::Value(_),
            ..
        } => 2,
        Site::Yield {
            asynchronous: false,
            src: YieldSource::IteratorResult(_),
            ..
        } => 3,
        Site::Yield {
            asynchronous: true,
            src: YieldSource::Value(_),
            ..
        } => 4,
        Site::Await {
            generator: false, ..
        } => 5,
        Site::Await {
            generator: true, ..
        } => 6,
        Site::Yield {
            asynchronous: true,
            src: YieldSource::IteratorResult(_),
            ..
        } => panic!("invalid site"),
    }
}
