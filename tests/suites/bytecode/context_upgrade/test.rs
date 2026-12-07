//! Handwritten controls for the context-dependent historical code steps.
#![forbid(unsafe_code)]
#![cfg(test)]

use core::convert::Infallible;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_code_history::{CodeMigrationError, CodeRecord, Step, Upgrade};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_records::{
    Constant, ConstantId, Declaration, Encoding, Function, FunctionId, FunctionKind, Instruction,
    Register, Target, Text,
};
use jillclimb_sections::{CompileOptions, Goal, Image, Layout, Sections};

const R: Register = Register(0);
const RETURN: Instruction = Instruction::Return { src: R };
const GLOBAL: Declaration = Declaration::GlobalFunction;

#[derive(Clone)]
struct Fixture {
    image: Image,
    options: CompileOptions,
    bytes: Vec<u8>,
}

impl Fixture {
    fn new(first: &str) -> Self {
        let names = [first, "x", "g", first, "g"];
        let text: Vec<u16> = names.iter().flat_map(|s| s.encode_utf16()).collect();
        let code = [
            declaration(0, GLOBAL),
            declaration(1, Declaration::Let),
            declaration(2, GLOBAL),
            Instruction::Closure {
                dst: R,
                function: FunctionId(0),
            },
            Instruction::StoreName {
                src: R,
                name: ConstantId(3),
                strict: false,
            },
            Instruction::Closure {
                dst: R,
                function: FunctionId(1),
            },
            Instruction::StoreName {
                src: R,
                name: ConstantId(4),
                strict: false,
            },
            handler(10),
            Instruction::Throw { src: R },
            Instruction::Jump { target: Target(12) },
            Instruction::EnterScope,
            Instruction::LeaveScope,
            RETURN,
            RETURN,
            RETURN,
        ];
        let image = Image::new(
            0,
            Layout {
                registers: 2,
                constants: names.len().try_into().unwrap(),
                instructions: code.len().try_into().unwrap(),
            },
            Sections {
                text_units: text.len().try_into().unwrap(),
                functions: 2,
                module_entries: 0,
            },
        )
        .unwrap();
        let mut bytes: Vec<u8> = text.into_iter().flat_map(u16::to_le_bytes).collect();
        bytes.resize(image.bytes, 0);
        let mut start = 0;
        for (id, name) in (0..).zip(names) {
            let len = name.encode_utf16().count().try_into().unwrap();
            Constant::String(Text { start, len })
                .encode(&mut bytes[image.constant(ConstantId(id)).unwrap()])
                .unwrap();
            start += len;
        }
        for id in 0..2 {
            Function {
                kind: FunctionKind::Normal,
                strict: false,
                entry: Target(13 + id),
                registers: 1,
                length: 0,
                name: Some(ConstantId(3 + id)),
                source_start: 0,
                source_end: 0,
            }
            .encode(&mut bytes[image.function(FunctionId(id)).unwrap()])
            .unwrap();
        }
        let mut fixture = Self {
            image,
            options: CompileOptions::default(),
            bytes,
        };
        for (index, op) in (0..).zip(code) {
            fixture.set(index, op);
        }
        fixture
    }

    fn set(&mut self, index: u32, op: Instruction) {
        op.encode(&mut self.bytes[self.image.instruction(Target(index)).unwrap()])
            .unwrap();
    }

    fn kind(&mut self, kind: FunctionKind) {
        self.change_function(0, |info| info.kind = kind);
    }

    fn change_function(&mut self, id: u32, change: impl FnOnce(&mut Function)) {
        let slot = &mut self.bytes[self.image.function(FunctionId(id)).unwrap()];
        let mut info = Function::decode(slot).unwrap();
        change(&mut info);
        info.encode(slot).unwrap();
    }

    fn formals() -> Self {
        let mut input = Self::new("arguments");
        input.change_function(0, |info| {
            info.kind = FunctionKind::Class;
            info.strict = true;
            info.length = 2;
            info.entry = Target(1);
        });
        for (slot, op) in (0..).zip([
            RETURN,
            Instruction::RunField { index: 0 },
            Instruction::RunField { index: 1 },
            declaration(2, Declaration::Var),
            declaration(1, Declaration::Var),
            declaration(0, Declaration::Const),
            Instruction::Arguments {
                dst: R,
                mapped: false,
            },
            Instruction::Initialize {
                name: ConstantId(0),
                src: R,
            },
            Instruction::Argument { dst: R, index: 0 },
            parameter(1, false),
            Instruction::Argument { dst: R, index: 1 },
            parameter(2, false),
            Instruction::EnterBody {
                parameter_expressions: false,
            },
            RETURN,
            RETURN,
        ]) {
            input.set(slot, op);
        }
        input
    }

    fn migrate(
        &mut self,
        version: u32,
        host: &Control,
        budget: &mut Budget,
    ) -> Result<(), Failure> {
        jillclimb_context_upgrade::migrate(
            host,
            budget,
            &self.image,
            self.options,
            &mut self.bytes,
            Upgrade::image(version).unwrap(),
            None,
        )
    }
}

#[derive(Default)]
struct Control {
    polls: AtomicUsize,
    stop: Option<usize>,
}

impl Host for Control {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.stop == Some(self.polls.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Failure<E = Infallible> {
    Fault(Fault<E>),
    Step(CodeMigrationError),
}

impl<E> From<Fault<E>> for Failure<E> {
    fn from(value: Fault<E>) -> Self {
        Self::Fault(value)
    }
}

impl<E> From<CodeMigrationError> for Failure<E> {
    fn from(value: CodeMigrationError) -> Self {
        Self::Step(value)
    }
}

struct BoundedHost(bool);

impl Host for BoundedHost {
    type Error = Payload;

    fn cancelled(&self) -> bool {
        self.0
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Payload([u8; 1024]);

impl fmt::Display for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host failure")
    }
}

impl std::error::Error for Payload {}

fn parameter(name: u32, strict: bool) -> Instruction {
    Instruction::StoreName {
        name: ConstantId(name),
        src: R,
        strict,
    }
}

fn declaration(index: u32, kind: Declaration) -> Instruction {
    Instruction::Declare {
        name: ConstantId(index),
        kind,
    }
}

fn handler(at: u32) -> Instruction {
    Instruction::Handler {
        target: Target(at),
        dst: R,
        scopes: 0,
    }
}

/// Version 2 could emit the same prologue for a function declaration and
/// an anonymous initializer. Neither may acquire a guessed global role.
#[test]
fn pre_marker_ambiguity() {
    let host = Control::default();
    let mut input = Fixture::new("𝒜");
    input.set(0, declaration(1, Declaration::Let));
    input.set(1, declaration(0, Declaration::Var));
    input.set(2, declaration(2, Declaration::Var));
    let work = 2 * 15 + 2;
    let incompatible = Step::References.incompatible(CodeRecord::Instruction);
    for preset in [Policy::default(), Policy::permissive()] {
        for goal in [Goal::Script, Goal::Eval] {
            input.options.goal = goal;
            for limit in [0, work - 1, work, work + 1] {
                let mut policy = preset.clone();
                policy.set(Resource::VerifyWork, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let mut copy = input.clone();
                let error = copy.migrate(2, &host, &mut budget).unwrap_err();
                assert_eq!(copy.bytes, input.bytes);
                if limit < work {
                    assert_eq!(
                        error,
                        Failure::Fault(Fault::Exhausted(Resource::VerifyWork))
                    );
                } else {
                    assert_eq!(budget.used(Resource::VerifyWork), work);
                    assert_eq!(error, Failure::Step(incompatible));
                }
            }
        }
    }
    let mut budget = Budget::new(&Policy::default());
    let mut plain = input.clone();
    plain.set(1, declaration(0, Declaration::Let));
    plain.migrate(2, &host, &mut budget).unwrap();
    let mut arrow = input.clone();
    arrow.kind(FunctionKind::Arrow);
    arrow.migrate(2, &host, &mut budget).unwrap();
    let mut later = input.clone();
    later.set(3, Instruction::EnterScope);
    later.migrate(2, &host, &mut budget).unwrap();
    let mut marked = Fixture::new("f");
    marked.migrate(2, &host, &mut budget).unwrap();
    input.options.goal = Goal::Module;
    input.migrate(2, &host, &mut budget).unwrap();
}

/// Large inline host errors must stay out of per-record scans.
/// Exercise both success and conversion of a terminal cause on a small stack.
#[test]
fn wide_host_on_bounded_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut input = Fixture::new(&"𝒜".repeat(129));
            let mut budget = Budget::new(&Policy::permissive());
            jillclimb_context_upgrade::migrate::<_, Failure<Payload>>(
                &BoundedHost(false),
                &mut budget,
                &input.image,
                input.options,
                &mut input.bytes,
                Upgrade::image(2).unwrap(),
                None,
            )
            .unwrap();
            assert_eq!(budget.used(Resource::VerifyWork), 2 * 15 + 2);
            let failed = jillclimb_context_upgrade::migrate::<_, Failure<Payload>>(
                &BoundedHost(true),
                &mut budget,
                &input.image,
                input.options,
                &mut input.bytes,
                Upgrade::image(2).unwrap(),
                None,
            );
            assert_eq!(failed, Err(Failure::Fault(Fault::Cancelled)));
            let mut formals = Fixture::formals();
            jillclimb_context_upgrade::migrate::<_, Failure<Payload>>(
                &BoundedHost(false),
                &mut Budget::new(&Policy::permissive()),
                &formals.image,
                formals.options,
                &mut formals.bytes,
                Upgrade::image(6).unwrap(),
                None,
            )
            .unwrap();
            let slot = formals.image.instruction(Target(11)).unwrap();
            assert_eq!(
                Instruction::decode(&formals.bytes[slot]),
                Some(parameter(2, true))
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A late UTF-16 difference is distinct even past the second chunk.
/// Cancellation wins at every poll and quota failures leave use unchanged.
#[test]
fn early_scan_is_bounded_and_cancellable() {
    let name = "𝒜".repeat(129);
    let mut input = Fixture::new(&name);
    input.set(0, declaration(0, Declaration::Var));
    input.set(2, declaration(2, Declaration::Var));
    let len = name.encode_utf16().count();
    input.bytes[2 * len - 2] ^= 1;
    // Successful admission continues through the two function records.
    let work = 2 * 15 + len + 2;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut exact = policy.clone();
        exact.set(Resource::VerifyWork, Limit::Finite(work));
        let mut budget = Budget::new(&exact);
        let success = Control::default();
        input.migrate(2, &success, &mut budget).unwrap();
        assert_eq!(budget.used(Resource::VerifyWork), work);
        assert_eq!(
            input.migrate(2, &Control::default(), &mut budget),
            Err(Fault::Exhausted(Resource::VerifyWork).into())
        );
        assert_eq!(budget.used(Resource::VerifyWork), work);
        let polls = success.polls.load(Ordering::Relaxed);
        assert!(polls > 10);
        for stop in 0..polls {
            let host = Control {
                stop: Some(stop),
                ..Control::default()
            };
            let mut budget = Budget::new(&policy);
            assert_eq!(
                input.migrate(2, &host, &mut budget),
                Err(Fault::Cancelled.into())
            );
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        }
    }
}

/// Identify malformed instruction, name and function records at the early
/// edge. A short host view is a capacity failure, even for valid records.
#[test]
fn corrupt_early_records() {
    let mut input = Fixture::new("f");
    input.set(0, declaration(0, Declaration::Var));
    input.set(2, declaration(2, Declaration::Var));
    let host = Control::default();
    for (at, record) in [
        (
            input.image.constant(ConstantId(3)).unwrap(),
            CodeRecord::Constant,
        ),
        (
            input.image.function(FunctionId(0)).unwrap(),
            CodeRecord::Function,
        ),
        (
            input.image.instruction(Target(4)).unwrap(),
            CodeRecord::Instruction,
        ),
    ] {
        let mut copy = input.clone();
        copy.bytes[at.start] = 255;
        let mut budget = Budget::new(&Policy::permissive());
        assert_eq!(
            copy.migrate(2, &host, &mut budget),
            Err(Step::References.malformed(record).into())
        );
    }
    input.bytes.pop();
    let mut budget = Budget::new(&Policy::permissive());
    assert_eq!(
        input.migrate(2, &host, &mut budget),
        Err(Fault::Capacity.into())
    );
    assert_eq!(budget.used(Resource::VerifyWork), 0);
}

/// The 6→7 edge repairs only strict simple-list stores. Larger schema
/// numbers never opt into that repair. Charges exclude unrelated bodies.
#[test]
fn strict_formal_selectors() {
    let original = Fixture::formals();
    let host = Control::default();
    let mut expected = original.clone();
    expected.set(9, parameter(1, true));
    expected.set(11, parameter(2, true));
    // Two function records, two scans of the thirteen-instruction strict
    // function and nine UTF-16 units in the implicit binding name.
    let work = 2 + 2 * 13 + 9;
    for preset in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1, 27, work - 1, work, work + 1] {
            let mut policy = preset.clone();
            policy.set(Resource::VerifyWork, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let mut input = original.clone();
            let result = input.migrate(6, &host, &mut budget);
            if limit < work {
                assert_eq!(result, Err(Fault::Exhausted(Resource::VerifyWork).into()));
                assert!(budget.used(Resource::VerifyWork) <= limit);
            } else {
                result.unwrap();
                assert_eq!(budget.used(Resource::VerifyWork), work);
                assert_eq!(input.bytes, expected.bytes);
            }
        }
        let mut later = original.clone();
        later.migrate(7, &host, &mut Budget::new(&preset)).unwrap();
        // Only the verifier can now reject these sloppy selectors.
        assert_eq!(later.bytes, original.bytes);
        let mut pattern = original.clone();
        pattern.set(3, declaration(2, Declaration::Let));
        let before = pattern.bytes.clone();
        pattern
            .migrate(6, &host, &mut Budget::new(&preset))
            .unwrap();
        assert_eq!(pattern.bytes, before);
    }
}

/// An arrow expression can omit the body marker. Jumps and handler
/// edges must still stay outside its recovered parameter prologue.
#[test]
fn strict_arrow_body() {
    let mut arrow = Fixture::formals();
    arrow.kind(FunctionKind::Arrow);
    arrow.change_function(0, |f| f.entry = Target(6));
    arrow.set(6, declaration(2, Declaration::Var));
    arrow.set(7, declaration(1, Declaration::Var));
    arrow.set(12, Instruction::Jump { target: Target(13) });
    let mut expected = arrow.clone();
    expected.set(9, parameter(1, true));
    expected.set(11, parameter(2, true));
    let host = Control::default();
    let mut copy = arrow.clone();
    copy.migrate(6, &host, &mut Budget::new(&Policy::default()))
        .unwrap();
    assert_eq!(copy.bytes, expected.bytes);
    for op in [Instruction::Jump { target: Target(8) }, handler(9)] {
        let mut copy = arrow.clone();
        copy.set(12, op);
        let before = copy.bytes.clone();
        assert_eq!(
            copy.migrate(6, &host, &mut Budget::new(&Policy::default())),
            Err(Step::StrictAssignments
                .incompatible(CodeRecord::Instruction)
                .into())
        );
        assert_eq!(copy.bytes, before);
    }
}

/// A strict region must match the whole original prologue before any
/// store in it is changed. Wrong declarations, names and roles fail closed.
#[test]
fn incompatible_formals() {
    let template = Fixture::formals();
    let step = Step::StrictAssignments;
    let bad = step.incompatible(CodeRecord::Instruction);
    let check = |mut input: Fixture, expected: CodeMigrationError| {
        let before = input.bytes.clone();
        let mut budget = Budget::new(&Policy::permissive());
        assert_eq!(
            input.migrate(6, &Control::default(), &mut budget),
            Err(expected.into())
        );
        assert_eq!(input.bytes, before);
    };
    for (index, op) in [
        (2, Instruction::RunField { index: 0 }),
        (4, declaration(1, Declaration::Const)),
        (
            6,
            Instruction::Arguments {
                dst: R,
                mapped: true,
            },
        ),
        (
            7,
            Instruction::Initialize {
                name: ConstantId(1),
                src: R,
            },
        ),
        (
            8,
            Instruction::Argument {
                dst: Register(1),
                index: 0,
            },
        ),
        (10, Instruction::Argument { dst: R, index: 0 }),
        (
            11,
            Instruction::StoreName {
                name: ConstantId(2),
                src: Register(1),
                strict: false,
            },
        ),
        (11, parameter(1, false)),
        (11, parameter(2, true)),
        (11, RETURN),
        (
            12,
            Instruction::EnterBody {
                parameter_expressions: true,
            },
        ),
        (12, RETURN),
    ] {
        let mut copy = template.clone();
        copy.set(index, op);
        check(copy, bad);
    }
    for (id, record) in [
        (1, step.incompatible(CodeRecord::Constant)),
        (99, step.malformed(CodeRecord::Constant)),
    ] {
        let mut copy = template.clone();
        copy.set(5, declaration(id, Declaration::Const));
        check(copy, record);
    }
    for end in [2, 4, 7, 12] {
        let mut copy = template.clone();
        copy.change_function(1, |f| f.entry = Target(end));
        check(copy, bad);
    }
    for entry in [0, 14, u32::MAX] {
        let mut copy = template.clone();
        copy.change_function(0, |f| f.entry = Target(entry));
        check(copy, step.malformed(CodeRecord::Function));
    }
    for kind in [FunctionKind::Method, FunctionKind::Arrow] {
        let mut copy = template.clone();
        copy.kind(kind);
        if kind.is_arrow() {
            copy.change_function(0, |f| f.entry = Target(3));
        }
        check(copy, bad);
    }
    let mut corrupted = template;
    corrupted.bytes[corrupted.image.instruction(Target(11)).unwrap()].fill(255);
    check(corrupted, step.malformed(CodeRecord::Instruction));
}

/// Cancellation at every poll remains terminal, including between the
/// in-place edits of an unpublished strict prologue.
#[test]
fn interrupt_formal_upgrade() {
    let template = Fixture::formals();
    for preset in [Policy::default(), Policy::permissive()] {
        let host = Control::default();
        let mut complete = template.clone();
        complete
            .migrate(6, &host, &mut Budget::new(&preset))
            .unwrap();
        let mut interrupted_edit = false;
        for stop in 0..host.polls.load(Ordering::Relaxed) {
            let host = Control {
                stop: Some(stop),
                ..Control::default()
            };
            let mut copy = template.clone();
            let mut budget = Budget::new(&preset);
            assert_eq!(
                copy.migrate(6, &host, &mut budget),
                Err(Fault::Cancelled.into())
            );
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            interrupted_edit |= copy.bytes != template.bytes && copy.bytes != complete.bytes;
        }
        assert!(interrupted_edit);
    }
}
