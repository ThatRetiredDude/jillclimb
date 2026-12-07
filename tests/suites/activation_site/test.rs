//! Check suspension metadata directly against compiled function regions.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_activation_site::{Site, SyncResume, YieldSource, site};
use jillclimb_bytecode::{FunctionId, Instruction, Target};
use jillclimb_cursor::Cursor;
use jillclimb_heap::{GeneratorState, Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, compile};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_programs::Programs;

/// Each suspension binds to one retained function and one window size.
/// An identical code image at a different index cannot redirect the callee.
#[test]
fn retained_sites() {
    let policy = Policy::default();
    let code = run(compile(
        &Local,
        "function* s(x){yield 1; yield* x}
        async function f(x){await x} async function* g(){yield 0}",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let mut budget = Budget::new(&policy);
    let mut programs = Programs::new();
    let id = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let other = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let mut heap = Heap::new();
    run(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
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
            if !matches!(
                code.instruction(cursor.pc).unwrap(),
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
            let start = kind.sync_resume(GeneratorState::SuspendedStart);
            let yielded = kind.sync_resume(GeneratorState::SuspendedYield);
            assert_eq!(kind.sync_resume(GeneratorState::Executing), None);
            assert_eq!(kind.sync_resume(GeneratorState::Completed), None);
            if info.kind.is_async() {
                assert_eq!((start, yielded), (None, None));
            } else {
                match code.instruction(cursor.pc).unwrap() {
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
