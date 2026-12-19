//! Synchronous verification requires only a cancellation signal.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_errors::BytecodeError;
use jillclimb_flow::VerificationSlot;
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};
use jillclimb_records::{
    Constant, ConstantId, Encoding, Instruction, ModuleEntry, ModuleEntryId, Register, Target, Text,
};
use jillclimb_sections::{CompileOptions, Goal, Image, Layout, Sections};

struct Signal {
    polls: AtomicUsize,
    stop_at: usize,
}

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.polls.fetch_add(1, Ordering::Relaxed) >= self.stop_at
    }
}

fn scan(
    entry: ModuleEntry,
    first: Instruction,
    policy: &Policy,
    stop_at: usize,
) -> Result<usize, Fault<Infallible>> {
    let signal = Signal {
        polls: AtomicUsize::new(0),
        stop_at,
    };
    let mut budget = Budget::new(policy);
    let image = Image::new(
        0,
        Layout {
            registers: 1,
            constants: 1,
            instructions: 3,
        },
        Sections {
            module_entries: 1,
            ..Sections::default()
        },
    )
    .unwrap();
    let mut bytes = vec![0; image.bytes()];
    Constant::String(Text { start: 0, len: 0 })
        .encode(&mut bytes[image.constant(ConstantId(0)).unwrap()])
        .unwrap();
    entry
        .encode(&mut bytes[image.module_entry(ModuleEntryId(0)).unwrap()])
        .unwrap();
    for (target, instruction) in (0..).zip([
        first,
        Instruction::LeaveScope,
        Instruction::Return { src: Register(0) },
    ]) {
        instruction
            .encode(&mut bytes[image.instruction(Target(target)).unwrap()])
            .unwrap();
    }

    let options = CompileOptions {
        goal: Goal::Module,
        strict: true,
    };
    let analysis = jillclimb_validation::verify(&image, &signal, &mut budget, &bytes, options)?;
    assert!(analysis.depths);
    let mut slots = [VerificationSlot::default(); 3];
    jillclimb_flow::verify(&signal, &mut budget, &image, &bytes, &mut slots)?;
    Ok(signal.polls.into_inner())
}

/// Each scan honors cancellation and limits without any runtime service.
#[test]
fn isolated_verification() {
    let request = ModuleEntry::Request {
        specifier: ConstantId(0),
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let polls = scan(request, Instruction::EnterScope, &policy, usize::MAX).unwrap();
        assert!(polls > 0);
        for at in 0..polls {
            assert_eq!(
                scan(request, Instruction::EnterScope, &policy, at),
                Err(Fault::Cancelled)
            );
        }
        assert_eq!(
            scan(
                ModuleEntry::ExportStar,
                Instruction::EnterScope,
                &policy,
                usize::MAX
            ),
            Err(Fault::Bytecode(BytecodeError::Module))
        );
        assert_eq!(
            scan(request, Instruction::LeaveScope, &policy, usize::MAX),
            Err(Fault::Bytecode(BytecodeError::ControlFlow))
        );
        policy.set(Resource::VerifyWork, Limit::Finite(0));
        assert_eq!(
            scan(request, Instruction::EnterScope, &policy, usize::MAX),
            Err(Fault::Exhausted(Resource::VerifyWork))
        );
    }
}

/// Overflow must leave the traversal charge unchanged.
#[test]
fn fixed_work_never_decreases() {
    let mut image = Image::new(
        0,
        Layout {
            registers: 1,
            constants: 0,
            instructions: 1,
        },
        Sections::default(),
    )
    .unwrap();
    assert_eq!(image.work(), 2);
    image.add_work(0).unwrap();
    assert_eq!(image.work(), 2);
    assert_eq!(image.add_work(usize::MAX), None);
    assert_eq!(image.work(), 2);
    image.add_work(usize::MAX - image.work()).unwrap();
    assert_eq!(image.add_work(1), None);
    assert_eq!(image.work(), usize::MAX);
}
