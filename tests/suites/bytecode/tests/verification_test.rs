//! Adversarial verification through the typed bytecode construction boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::future::pending;
use std::io;
use std::ops::Range;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    BinaryOp, Builder, BytecodeError, CompileOptions, Condition, Constant, ConstantId, Cursor,
    Declaration, Forward, Function, FunctionKind, ImageHost, Instruction, Layout, Program,
    Register, Sections, Target, Text, UnaryOp, VerificationHost,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Reservation, Resource};

const RETURN: Instruction = Instruction::Return { src: Register(0) };
const TINY: Layout = layout(1, 0, 1);

#[derive(Default)]
struct Storage {
    mode: Mode,
    cancelled: AtomicBool,
    token: Arc<()>,
    requests: AtomicUsize,
    visible: Arc<Mutex<Option<Range<usize>>>>,
}

impl Storage {
    async fn builder<'a>(
        &self,
        budget: &'a mut Budget,
        layout: Layout,
    ) -> Result<(Builder<Self>, Reservation<'a>), Fault<io::Error>> {
        Builder::new(self, budget, "", CompileOptions::default(), layout).await
    }

    fn verify_one(&self, budget: &mut Budget, registers: u32) -> Result<usize, Fault<io::Error>> {
        let layout = Layout { registers, ..TINY };
        let (mut code, mut guard) = ready(self.builder(budget, layout))?;
        code.emit(RETURN).unwrap();
        let program = ready(code.finish(self, &mut guard))?;
        assert_eq!(guard.used(Resource::MemoryBytes), program.byte_len());
        Ok(program.byte_len())
    }

    fn assert_released(&self, budget: &Budget) {
        assert_eq!(Arc::strong_count(&self.token), 1);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

impl Host for Storage {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl jillclimb_bytecode::PatternHost for Storage {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).map_err(io::Error::other)?;
        rows.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(rows)
    }
}

impl ImageHost for Storage {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Buffer;
    async fn bytecode_buffer(&self, bytes: usize) -> Result<Buffer, Self::Error> {
        self.requests.fetch_add(1, Relaxed);
        if self.mode == Mode::Refuse {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        assert!(bytes <= 1_048_576, "unexpected request of {bytes} bytes");
        let end = bytes + usize::from(matches!(self.mode, Mode::Oversized | Mode::Offset));
        let buffer = Buffer {
            // Reserve one extra byte so a later view can grow in place.
            bytes: vec![0xff; end + 1],
            mode: self.mode,
            visible: Arc::clone(&self.visible),
            read_start: usize::from(self.mode == Mode::ShortRead || self.mode == Mode::Offset),
            write_trim: usize::from(self.mode == Mode::ShortWrite || self.mode == Mode::Offset),
            _token: Arc::clone(&self.token),
        };
        if self.mode == Mode::Suspend {
            pending::<()>().await;
        }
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
        rows.try_reserve_exact(count).map_err(io::Error::other)?;
        rows.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(rows)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Normal,
    ShortRead,
    ShortWrite,
    Oversized,
    Offset,
    Refuse,
    Suspend,
    FlipBit(usize),
}

struct Buffer {
    bytes: Vec<u8>,
    mode: Mode,
    read_start: usize,
    write_trim: usize,
    _token: Arc<()>,
    visible: Arc<Mutex<Option<Range<usize>>>>,
}

impl Buffer {
    fn range(&self) -> Range<usize> {
        self.visible
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(self.read_start..self.bytes.len() - 1)
    }
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[self.range()]
    }
}

impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        let len = self.range().end - self.write_trim;
        if let Mode::FlipBit(bit) = self.mode {
            self.bytes[bit / 8] ^= 1 << (bit % 8);
        }
        &mut self.bytes[..len]
    }
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

const fn layout(registers: u32, constants: u32, instructions: u32) -> Layout {
    Layout {
        registers,
        constants,
        instructions,
    }
}

/// Only a bytecode error with its original typed cause counts as a rejection.
#[track_caller]
fn rejection(result: Result<Program<Buffer>, Fault<io::Error>>) -> Option<BytecodeError> {
    let fault = result.err()?;
    let Fault::Bytecode(cause) = fault else {
        panic!("unexpected verification failure: {fault:?}");
    };
    assert_eq!(fault.source().unwrap().downcast_ref(), Some(&cause));
    Some(cause)
}

/// Every operand is checked, even for unreachable instructions and the largest index.
#[test]
fn operand_bounds() {
    let host = Storage::default();
    let layout = layout(1, 1, 3);
    let load = |dst, constant| Instruction::LoadConstant { dst, constant };
    let unary = |dst, src| Instruction::Unary {
        dst,
        op: UnaryOp::Minus,
        src,
    };
    let binary = |dst, left, right| Instruction::Binary {
        dst,
        op: BinaryOp::Add,
        left,
        right,
    };
    let zero = Register(0);
    for index in [0, 1, u32::MAX] {
        let operand = Register(index);
        for instruction in [
            load(operand, ConstantId(0)),
            load(zero, ConstantId(index)),
            unary(operand, zero),
            unary(zero, operand),
            binary(operand, zero, zero),
            binary(zero, operand, zero),
            binary(zero, zero, operand),
            Instruction::Move {
                dst: operand,
                src: zero,
            },
            Instruction::Move {
                dst: zero,
                src: operand,
            },
            Instruction::Branch {
                test: operand,
                when: Condition::Truthy,
                target: Target(0),
            },
            Instruction::Return { src: operand },
            Instruction::Throw { src: operand },
        ] {
            let mut budget = Budget::new(&Policy::permissive());
            let (mut code, mut guard) = ready(host.builder(&mut budget, layout)).unwrap();
            code.constant(Constant::Null).unwrap();
            code.emit(RETURN).unwrap();
            code.emit(instruction).unwrap();
            code.emit(RETURN).unwrap();
            let program = ready(code.finish(&host, &mut guard));
            if index == 0 {
                let program = program.unwrap();
                assert_eq!(program.instruction(Target(1)), Some(instruction));
            } else {
                assert!(
                    matches!(program, Err(Fault::Bytecode(BytecodeError::Operand))),
                    "{instruction:?}"
                );
            }
        }
    }
}

/// A partial constant or instruction table and a fallthrough off the end are invalid.
#[test]
fn incomplete_programs() {
    let host = Storage::default();
    let fallthrough = Instruction::Unary {
        dst: Register(0),
        op: UnaryOp::Void,
        src: Register(0),
    };
    for (layout, instruction, expected) in [
        (layout(1, 1, 1), RETURN, BytecodeError::Incomplete),
        (layout(1, 0, 2), RETURN, BytecodeError::Incomplete),
        (TINY, fallthrough, BytecodeError::ControlFlow),
        (
            TINY,
            Instruction::Branch {
                test: Register(0),
                when: Condition::Falsy,
                target: Target(0),
            },
            BytecodeError::ControlFlow,
        ),
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        let (mut code, mut guard) = ready(host.builder(&mut budget, layout)).unwrap();
        code.emit(instruction).unwrap();
        assert_eq!(
            rejection(ready(code.finish(&host, &mut guard))),
            Some(expected)
        );
        drop(guard);
        host.assert_released(&budget);
    }
}

/// A self-loop has a valid target. One past the code and the largest possible
/// ordinal are invalid even if their bytes would fit in non-code storage.
#[test]
fn jump_bounds() {
    let host = Storage::default();
    for index in [0, 1, u32::MAX] {
        let mut budget = Budget::new(&Policy::permissive());
        let (mut code, mut guard) = ready(host.builder(&mut budget, TINY)).unwrap();
        code.emit(Instruction::Jump {
            target: Target(index),
        })
        .unwrap();
        let result = ready(code.finish(&host, &mut guard));
        if index == 0 {
            assert!(result.is_ok());
        } else {
            assert!(matches!(
                result,
                Err(Fault::Bytecode(BytecodeError::ControlFlow))
            ));
        }
    }
}

/// Changing any bit of a pending opcode, operand or padding invalidates
/// the handle and must prevent publication under either preset.
#[test]
fn changed_pending_instruction() {
    let r = Register(0);
    for edge in [
        Forward::Jump,
        Forward::Branch {
            test: r,
            when: Condition::Falsy,
        },
        Forward::Handler { dst: r, scopes: 0 },
        Forward::Yield { dst: r, src: r },
        Forward::YieldResult { dst: r, src: r },
    ] {
        check_pending_bits(edge);
    }
}

fn check_pending_bits(edge: Forward) {
    let width = TINY.byte_len(0, Sections::default()).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for bit in 0..width * 8 {
            let host = Storage {
                mode: Mode::FlipBit(bit),
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            let (mut code, mut guard) = ready(host.builder(&mut budget, TINY)).unwrap();
            let result = code.writer(|mut writer| {
                let patch = writer.forward(edge).unwrap();
                writer.patch(patch, Target(0))
            });
            let Err(error @ Fault::Bytecode(BytecodeError::StalePatch)) = result else {
                panic!("{edge:?} bit {bit} returned {result:?}");
            };
            assert_eq!(
                error.source().unwrap().downcast_ref::<BytecodeError>(),
                Some(&BytecodeError::StalePatch)
            );
            assert!(matches!(
                ready(code.finish(&host, &mut guard)),
                Err(Fault::Bytecode(BytecodeError::Incomplete))
            ));
            drop(guard);
            host.assert_released(&budget);
        }
    }
}

/// A failed reservation is retryable. A short or oversized view during
/// resolution leaves the instruction pending even after capacity recovers.
#[test]
fn changed_pending_extent() {
    let layout = layout(1, 0, 2);
    let size = layout.byte_len(0, Sections::default()).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        for end in [size - 1, size + 1] {
            let mut budget = Budget::new(&policy);
            let (mut code, mut guard) = ready(host.builder(&mut budget, layout)).unwrap();
            code.writer(|mut writer| {
                *host.visible.lock().unwrap() = Some(0..end);
                assert!(matches!(
                    writer.forward(Forward::Jump),
                    Err(Fault::Capacity)
                ));
                assert_eq!(writer.current(), Target(0));
                *host.visible.lock().unwrap() = None;
                let patch = writer.forward(Forward::Jump).unwrap();
                let to = writer.emit(RETURN).unwrap();
                *host.visible.lock().unwrap() = Some(0..end);
                assert!(matches!(writer.patch(patch, to), Err(Fault::Capacity)));
            });
            *host.visible.lock().unwrap() = None;
            assert!(matches!(
                ready(code.finish(&host, &mut guard)),
                Err(Fault::Bytecode(BytecodeError::Incomplete))
            ));
            drop(guard);
            host.assert_released(&budget);
        }
    }
}

/// Even a complete last patch grants no right to publish after cancellation.
#[test]
fn cancelled_after_patch() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let (mut code, mut guard) = ready(host.builder(&mut budget, TINY)).unwrap();
        code.writer(|mut writer| {
            let patch = writer.forward(Forward::Jump).unwrap();
            writer.patch(patch, Target(0)).unwrap();
        });
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            ready(code.finish(&host, &mut guard)),
            Err(Fault::Cancelled)
        ));
        drop(guard);
        host.assert_released(&budget);
    }
}

/// Malformed layouts and quota exhaustion must fail before requesting
/// storage or charging work. Only exhaustion stops the budget.
#[test]
fn layout_preflight() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        for layout in [layout(0, 0, 1), layout(1, 0, 0)] {
            assert!(matches!(
                ready(host.builder(&mut budget, layout)),
                Err(Fault::Bytecode(BytecodeError::Layout))
            ));
            budget.check(&host).unwrap();
            assert_eq!(budget.used(Resource::VerifyWork), 0);
            host.assert_released(&budget);
        }
    }
    for layout in [layout(1, u32::MAX, 1), layout(1, 0, u32::MAX)] {
        let mut budget = Budget::new(&Policy::default());
        for request in [layout, TINY] {
            assert!(matches!(
                ready(host.builder(&mut budget, request)),
                Err(Fault::Exhausted(Resource::VerifyWork))
            ));
            assert_eq!(budget.used(Resource::VerifyWork), 0);
            host.assert_released(&budget);
        }
    }
    assert_eq!(host.requests.load(Relaxed), 0);
}

/// Both views of the host buffer are checked. Refusal preserves the host error.
#[test]
fn invalid_capacity_and_refusal() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Storage::default();
        for mode in [
            Mode::ShortRead,
            Mode::ShortWrite,
            Mode::Oversized,
            Mode::Offset,
            Mode::Refuse,
        ] {
            host.mode = mode;
            let mut budget = Budget::new(&policy);
            let error = host.verify_one(&mut budget, 1).unwrap_err();
            if mode == Mode::Refuse {
                assert!(
                    matches!(error, Fault::Host(err) if err.kind() == io::ErrorKind::QuotaExceeded)
                );
            } else {
                assert!(matches!(error, Fault::Capacity));
            }
            host.assert_released(&budget);
        }
        host.mode = Mode::Normal;
        let mut budget = Budget::new(&policy);
        host.verify_one(&mut budget, 1).unwrap();
    }
}

/// A tiny instruction stream cannot hide excessive register claims. Limiting one
/// resource under an otherwise permissive policy still enforces its precise boundary.
#[test]
fn verification_limits() {
    let host = Storage::default();
    let mut baseline = Budget::new(&Policy::permissive());
    let bytes = host.verify_one(&mut baseline, 17).unwrap();
    assert_eq!(baseline.used(Resource::VerifyWork), 18);
    for (resource, needed) in [(Resource::VerifyWork, 18), (Resource::MemoryBytes, bytes)] {
        for limit in [0, needed - 1, needed, needed + 1] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let outcome = host.verify_one(&mut budget, 17);
            if limit < needed {
                assert!(matches!(outcome, Err(Fault::Exhausted(r)) if r == resource));
            } else {
                assert_eq!(outcome.unwrap(), bytes);
            }
            host.assert_released(&budget);
        }
    }
    let mut budget = Budget::new(&Policy::default());
    assert!(matches!(
        host.verify_one(&mut budget, u32::MAX),
        Err(Fault::Exhausted(Resource::VerifyWork))
    ));
}

/// Dropping a pending request or polling it after cancellation releases
/// partial storage even when the underlying host future never becomes ready.
#[test]
fn interrupted_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage {
            mode: Mode::Suspend,
            ..Storage::default()
        };
        for resume in [false, true] {
            let mut budget = Budget::new(&policy);
            {
                let mut request = pin!(host.builder(&mut budget, TINY));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert_eq!(Arc::strong_count(&host.token), 2);
                if resume {
                    host.cancelled.store(true, Relaxed);
                    assert!(matches!(
                        request.poll(&mut cx),
                        Poll::Ready(Err(Fault::Cancelled))
                    ));
                }
            }
            host.assert_released(&budget);
        }
    }
}

fn private_program(
    script: &[Instruction],
    kind: FunctionKind,
    body: &[Instruction],
) -> Result<Program<Buffer>, Fault<io::Error>> {
    private_body(script, private_header(kind), body)
}

fn private_header(kind: FunctionKind) -> Function {
    Function {
        entry: Target(0),
        registers: 2,
        kind,
        strict: true,
        name: None,
        length: 0,
        source_start: 0,
        source_end: 0,
    }
}

fn private_body(
    script: &[Instruction],
    mut header: Function,
    body: &[Instruction],
) -> Result<Program<Buffer>, Fault<io::Error>> {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let instructions = u32::try_from(script.len() + body.len()).unwrap();
    let sections = Sections {
        text_units: 4,
        functions: 1,
        module_entries: 0,
    };
    let (mut code, mut memory) = ready(Builder::with_sections(
        &host,
        &mut budget,
        "",
        CompileOptions::default(),
        layout(2, 4, instructions),
        sections,
    ))?;
    for unit in [0x0123, 0x78, 0x23, 0x78] {
        code.unit(unit).unwrap();
    }
    for constant in [
        Constant::String(Text { start: 2, len: 2 }),
        Constant::String(Text { start: 0, len: 2 }),
        Constant::String(Text { start: 2, len: 1 }),
        Constant::Undefined,
    ] {
        code.constant(constant).unwrap();
    }
    header.entry = Target(u32::try_from(script.len()).unwrap());
    code.function(header).unwrap();
    for &op in script.iter().chain(body) {
        code.emit(op).unwrap();
    }
    let result = ready(code.finish(&host, &mut memory));
    drop(memory);
    if result.is_err() {
        host.assert_released(&budget);
    }
    result
}

/// Function kinds, argument prologues and strictness cannot carry into
/// the adjacent body. The first invalid body determines the error.
/// Valid pairs have identical structural charges.
#[test]
fn adjacent_region_roles() {
    use jillclimb_bytecode::FunctionKind as K;
    let dst = Register(0);
    let arguments = Instruction::Arguments { dst, mapped: true };
    let ready_async = Instruction::Await { dst, src: dst };
    let base = Instruction::SuperBase { dst };
    let ctor = Instruction::SuperConstructor { dst };
    let generator = Instruction::GeneratorStart;
    let fields = Instruction::RunField { index: 0 };
    let operand = Some(BytecodeError::Operand);
    let flow = Some(BytecodeError::ControlFlow);
    let cases = [
        (K::Normal, false, arguments, None),
        (K::Normal, true, arguments, operand),
        (K::Arrow, false, arguments, operand),
        (
            K::Normal,
            false,
            Instruction::EnterBody {
                parameter_expressions: false,
            },
            None,
        ),
        (K::Async, true, ready_async, None),
        (K::Normal, true, ready_async, operand),
        (K::Method, true, base, None),
        (K::Method, true, ctor, operand),
        (K::Arrow, true, ctor, None),
        (K::Initializer, true, base, None),
        (K::Normal, true, base, operand),
        (K::Generator, false, generator, None),
        (K::Generator, true, RETURN, flow),
        (K::Normal, true, generator, flow),
        (K::Class, true, fields, None),
        (K::DefaultBase, true, fields, None),
        (K::DerivedClass, true, fields, flow),
        (
            K::DerivedClass,
            true,
            Instruction::DerivedStart { fields: 0 },
            None,
        ),
    ];
    let sections = Sections {
        functions: 2,
        ..Sections::default()
    };
    let host = Storage::default();
    for &a in &cases {
        for &b in &cases {
            let mut budget = Budget::new(&Policy::default());
            let (mut code, mut memory) = ready(Builder::with_sections(
                &host,
                &mut budget,
                "",
                CompileOptions::default(),
                layout(1, 0, 5),
                sections,
            ))
            .unwrap();
            code.emit(RETURN).unwrap();
            for (at, (kind, strict, op, _)) in [(1, a), (3, b)] {
                code.function(Function {
                    entry: Target(at),
                    strict,
                    ..private_header(kind)
                })
                .unwrap();
                code.emit(op).unwrap();
                code.emit(RETURN).unwrap();
            }
            let result = ready(code.finish(&host, &mut memory));
            if let Some(error) = a.3.or(b.3) {
                assert_eq!(rejection(result), Some(error), "{a:?} then {b:?}");
            } else {
                let program = result.unwrap();
                // Five registers, five instructions and two function headers.
                assert_eq!(program.verify_work(), 12);
                assert_eq!(memory.used(Resource::VerifyWork), 12);
            }
            drop(memory);
            host.assert_released(&budget);
        }
    }
}

/// Static field and block closures have a class home and no declared
/// parameters or name. Ordinary function metadata cannot impersonate one.
#[test]
fn static_initializers() {
    let make = |dst, class, index| Instruction::StaticInitializer {
        dst: Register(dst),
        class: Register(class),
        function: jillclimb_bytecode::FunctionId(index),
    };
    for kind in [FunctionKind::Method, FunctionKind::Initializer] {
        let op = make(1, 0, 0);
        let program = private_program(&[op, RETURN], kind, &[RETURN]).unwrap();
        assert_eq!(program.instruction(Target(0)), Some(op));
        for bad in [make(2, 0, 0), make(1, 2, 0), make(1, 0, 1)] {
            assert_eq!(
                rejection(private_program(&[bad, RETURN], kind, &[RETURN])),
                Some(BytecodeError::Operand)
            );
        }
        let header = private_header(kind);
        for bad in [
            Function {
                length: 1,
                ..header
            },
            Function {
                strict: false,
                ..header
            },
            Function {
                name: Some(ConstantId(0)),
                ..header
            },
            Function {
                kind: FunctionKind::AsyncMethod,
                ..header
            },
            Function {
                kind: FunctionKind::Normal,
                ..header
            },
        ] {
            // Without the use site, only malformed initializer headers fail.
            let malformed =
                (bad.kind == FunctionKind::Initializer).then_some(BytecodeError::Function);
            assert_eq!(
                rejection(private_body(&[RETURN], bad, &[RETURN])),
                malformed
            );
            assert_eq!(
                rejection(private_body(&[op, RETURN], bad, &[RETURN])),
                Some(malformed.unwrap_or(BytecodeError::Operand))
            );
        }
    }
}

/// All six selectors preserve placement. Private output requires an
/// anonymous strict method, a valid private spelling and matching accessor arity.
#[test]
fn private_methods() {
    use jillclimb_bytecode::{MethodKind, PrivateMethodKind};

    for (kind, role, is_static) in [
        (
            PrivateMethodKind::InstanceMethod,
            MethodKind::ClassMethod,
            false,
        ),
        (
            PrivateMethodKind::InstanceGetter,
            MethodKind::ClassGetter,
            false,
        ),
        (
            PrivateMethodKind::InstanceSetter,
            MethodKind::ClassSetter,
            false,
        ),
        (
            PrivateMethodKind::StaticMethod,
            MethodKind::ClassMethod,
            true,
        ),
        (
            PrivateMethodKind::StaticGetter,
            MethodKind::ClassGetter,
            true,
        ),
        (
            PrivateMethodKind::StaticSetter,
            MethodKind::ClassSetter,
            true,
        ),
    ] {
        assert_eq!(kind.is_static(), is_static);
        assert_eq!(kind.method_kind(), role);
        let make = |class, name, id| Instruction::DefinePrivateMethod {
            class: Register(class),
            name: ConstantId(name),
            function: jillclimb_bytecode::FunctionId(id),
            kind,
        };
        let header = private_header(FunctionKind::Method);
        let script = [make(0, 0, 0), RETURN];
        let program = private_body(&script, header, &[RETURN]).unwrap();
        assert_eq!(program.instruction(Target(0)), Some(script[0]));
        for op in [
            make(2, 0, 0),
            make(0, 1, 0),
            make(0, 2, 0),
            make(0, 3, 0),
            make(0, 0, 1),
        ] {
            assert_eq!(
                rejection(private_body(&[op, RETURN], header, &[RETURN])),
                Some(BytecodeError::Operand)
            );
        }
        for bad in [
            Function {
                strict: false,
                ..header
            },
            Function {
                name: Some(ConstantId(0)),
                ..header
            },
            private_header(FunctionKind::Class),
            private_header(FunctionKind::Initializer),
        ] {
            assert_eq!(
                rejection(private_body(&script, bad, &[RETURN])),
                Some(BytecodeError::Operand)
            );
        }
        for length in [1, 2] {
            let expected =
                role == MethodKind::ClassMethod || (role == MethodKind::ClassSetter && length == 1);
            let metadata = Function { length, ..header };
            assert_eq!(
                rejection(private_body(&script, metadata, &[RETURN])),
                (!expected).then_some(BytecodeError::Operand)
            );
        }
        let invalid_accessor = (role != MethodKind::ClassMethod).then_some(BytecodeError::Operand);
        assert_eq!(
            rejection(private_program(
                &script,
                FunctionKind::AsyncMethod,
                &[RETURN]
            )),
            invalid_accessor
        );
        for k in [
            FunctionKind::GeneratorMethod,
            FunctionKind::AsyncGeneratorMethod,
        ] {
            let body = [Instruction::GeneratorStart, RETURN];
            assert_eq!(
                rejection(private_program(&script, k, &body)),
                invalid_accessor
            );
        }
    }
}

/// Private list storage must stay disjoint from class operands and
/// initializer destinations in either instruction order.
#[test]
fn classes_cannot_alias_a_list() {
    use jillclimb_bytecode::{FunctionId, PrivateMethodKind as P};

    let list = Instruction::StartList { list: Cursor(0) };
    let function = FunctionId(0);
    let check = |op, valid: bool| {
        for script in [[list, op, RETURN], [op, list, RETURN]] {
            let built = private_program(&script, FunctionKind::Method, &[RETURN]);
            assert_eq!(
                rejection(built),
                (!valid).then_some(BytecodeError::Operand),
                "{script:?}"
            );
        }
    };
    for i in [0, 1, 2, u32::MAX] {
        let class = Register(i);
        for kind in [
            P::InstanceMethod,
            P::InstanceGetter,
            P::InstanceSetter,
            P::StaticMethod,
            P::StaticGetter,
            P::StaticSetter,
        ] {
            let op = Instruction::DefinePrivateMethod {
                class,
                name: ConstantId(0),
                function,
                kind,
            };
            check(op, i == 0);
        }
        for j in [0, 1, 2, u32::MAX] {
            let op = Instruction::StaticInitializer {
                dst: Register(j),
                class,
                function,
            };
            check(op, i == 0 && j == 0);
        }
    }
}

/// Private declarations require a new lexical scope, even in a function
/// with a separate parameter environment. Only an initializer can add a field.
#[test]
fn private_declarations_and_initialization() {
    let name = ConstantId(0);
    let declare = Instruction::Declare {
        name,
        kind: Declaration::PrivateName,
    };
    let script = [
        Instruction::EnterScope,
        declare,
        Instruction::LeaveScope,
        RETURN,
    ];
    let add = Instruction::AddPrivate {
        object: Register(0),
        name,
        value: Register(1),
    };
    let kind = FunctionKind::Initializer;
    let program = private_program(&script, kind, &[add, RETURN]).unwrap();
    assert!(matches!(
        program.instruction(Target(1)),
        Some(Instruction::Declare {
            name: ConstantId(0),
            kind: Declaration::PrivateName,
        })
    ));
    assert!(matches!(
        program.instruction(Target(4)),
        Some(Instruction::AddPrivate {
            object: Register(0),
            name: ConstantId(0),
            value: Register(1),
        })
    ));
    assert_eq!(
        rejection(private_program(&[add, RETURN], kind, &[RETURN])),
        Some(BytecodeError::Operand)
    );
    assert_eq!(
        rejection(private_program(&[declare, RETURN], kind, &[RETURN])),
        Some(BytecodeError::ControlFlow)
    );
    for other in [
        FunctionKind::Normal,
        FunctionKind::Class,
        FunctionKind::Method,
    ] {
        assert_eq!(
            rejection(private_program(&script, other, &[add, RETURN])),
            Some(BytecodeError::Operand)
        );
    }
    for parameter_expressions in [false, true] {
        let body = [
            Instruction::EnterBody {
                parameter_expressions,
            },
            declare,
            RETURN,
        ];
        assert_eq!(
            rejection(private_program(&[RETURN], FunctionKind::Normal, &body)),
            Some(BytecodeError::ControlFlow)
        );
    }
}

/// Each private operation checks the complete UTF-16 number sign, a
/// nonempty name and both ordinary registers, even in unreachable code.
#[test]
fn private_operands() {
    let kind = FunctionKind::Initializer;
    for index in [0, 1, 2, 3, u32::MAX] {
        let name = ConstantId(index);
        let declare = Instruction::Declare {
            name,
            kind: Declaration::PrivateName,
        };
        let script = [Instruction::EnterScope, declare, RETURN];
        assert_eq!(
            rejection(private_program(&script, kind, &[RETURN])),
            (index != 0).then_some(BytecodeError::Operand)
        );
        for (object, dst) in [(0, 1), (2, 1), (0, 2)] {
            let object = Register(object);
            let dst = Register(dst);
            let ops = [
                Instruction::GetPrivate { dst, object, name },
                Instruction::HasPrivate { dst, object, name },
                Instruction::SetPrivate {
                    object,
                    name,
                    value: dst,
                },
                Instruction::AddPrivate {
                    object,
                    name,
                    value: dst,
                },
            ];
            assert_ne!(ops[0], ops[1]);
            assert_ne!(ops[2], ops[3]);
            for op in ops {
                let program = private_program(&[RETURN], kind, &[RETURN, op, RETURN]);
                if index == 0 && object.0 < 2 && dst.0 < 2 {
                    assert_eq!(program.unwrap().instruction(Target(2)), Some(op));
                    let list = Instruction::StartList { list: Cursor(0) };
                    assert_eq!(
                        rejection(private_program(&[RETURN], kind, &[op, list, RETURN])),
                        Some(BytecodeError::Operand)
                    );
                } else {
                    assert_eq!(rejection(program), Some(BytecodeError::Operand));
                }
            }
        }
    }
}

/// No control transfer may skip scope entry and enter a private declaration
/// batch. An object environment also cannot substitute for a class's scope.
#[test]
fn private_declaration_edges() {
    let declare = Instruction::Declare {
        name: ConstantId(0),
        kind: Declaration::PrivateName,
    };
    let kind = FunctionKind::Normal;
    for dest in [1, 2] {
        let target = Target(dest);
        for edge in [
            Instruction::Jump { target },
            Instruction::Branch {
                test: Register(0),
                target,
                when: Condition::Truthy,
            },
        ] {
            let script = [
                edge,
                Instruction::EnterScope,
                declare,
                Instruction::LeaveScope,
                RETURN,
            ];
            assert_eq!(
                rejection(private_program(&script, kind, &[RETURN])),
                (dest != 1).then_some(BytecodeError::ControlFlow)
            );
        }
    }
    for dest in [2, 3] {
        let script = [
            Instruction::Handler {
                target: Target(dest),
                dst: Register(0),
                scopes: 0,
            },
            Instruction::Throw { src: Register(0) },
            Instruction::EnterScope,
            declare,
            Instruction::LeaveScope,
            RETURN,
        ];
        assert_eq!(
            rejection(private_program(&script, kind, &[RETURN])),
            (dest != 2).then_some(BytecodeError::ControlFlow)
        );
    }
    let script = [
        Instruction::EnterWith {
            object: Register(0),
        },
        declare,
        RETURN,
    ];
    assert_eq!(
        rejection(private_program(&script, kind, &[RETURN])),
        Some(BytecodeError::ControlFlow)
    );
}

/// A visible prefix never authorizes emission, verification or reuse
/// of an image with a changed extent, even if the requested slot fits.
#[test]
fn changed_image_extent() {
    let source = include_str!("verification_cases/changed_image_extent_source.raw.js");
    let layout = layout(1, 1, 2);
    let size = layout.byte_len(source.len(), Sections::default()).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let target = Storage::default();
        for end in [size - 1, size + 1] {
            let mut budget = Budget::new(&policy);
            for invalidate_finish in [true, false] {
                let (mut code, mut guard) = ready(Builder::new(
                    &host,
                    &mut budget,
                    source,
                    CompileOptions::default(),
                    layout,
                ))
                .unwrap();
                *host.visible.lock().unwrap() = Some(0..end);
                assert!(matches!(
                    code.constant(Constant::Number(81.0)),
                    Err(Fault::Capacity)
                ));
                assert!(matches!(code.emit(RETURN), Err(Fault::Capacity)));
                assert_eq!(code.current(), Target(0));
                *host.visible.lock().unwrap() = None;
                let id = code.constant(Constant::Number(42.0)).unwrap();
                let load = Instruction::LoadConstant {
                    dst: Register(0),
                    constant: id,
                };
                code.emit(load).unwrap();
                code.emit(RETURN).unwrap();
                if invalidate_finish {
                    *host.visible.lock().unwrap() = Some(0..end);
                    assert!(matches!(
                        ready(code.finish(&host, &mut guard)),
                        Err(Fault::Capacity)
                    ));
                } else {
                    let program = ready(code.finish(&host, &mut guard)).unwrap();
                    let mut once = policy.clone();
                    once.set(Resource::Fuel, Limit::Finite(size));
                    let mut other = Budget::new(&once);
                    let requests = target.requests.load(Relaxed);
                    // An equal-length shift cannot replace a verified image either.
                    for range in [0..end, 1..size + 1] {
                        *host.visible.lock().unwrap() = Some(range);
                        assert!(program.source().is_none());
                        assert!(program.constant(id).is_none());
                        assert!(program.instruction(Target(0)).is_none());
                        assert!(program.borrowed().is_none());
                        assert!(matches!(
                            ready(program.duplicate(&target, &mut other)),
                            Err(Fault::Capacity)
                        ));
                        assert_eq!(other.used(Resource::Fuel), 0);
                        assert_eq!(target.requests.load(Relaxed), requests);
                        target.assert_released(&other);
                    }
                    *host.visible.lock().unwrap() = None;
                    // The recovered allocation needs only one copy's fuel.
                    let copy = ready(program.duplicate(&target, &mut other)).unwrap();
                    assert_eq!(copy.program().constant(id), Some(Constant::Number(42.0)));
                    drop(copy);
                    assert_eq!(other.used(Resource::Fuel), size);
                    target.assert_released(&other);
                    let body = program.borrowed().unwrap();
                    assert_eq!(body.source(), Some(source));
                    assert_eq!(body.constant(id), Some(Constant::Number(42.0)));
                    assert_eq!(body.instruction(Target(0)), Some(load));
                }
                *host.visible.lock().unwrap() = None;
                drop(guard);
                host.assert_released(&budget);
            }
        }
    }
}

/// A failed limb callback must keep its original cause and leave the cursor
/// unchanged. Retrying scrubs partial output, including the next chunk.
#[test]
fn limb_callback_failure_and_retry() {
    const CAPACITY: u32 = 257;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        {
            let (mut code, mut memory) = ready(Builder::with_text(
                &host,
                &mut budget,
                include_str!("verification_cases/limb_callback_failure_and_retry_source.raw.js"),
                CompileOptions::default(),
                layout(1, 1, 2),
                1 + 2 * CAPACITY,
            ))
            .unwrap();
            code.unit(0xd800).unwrap();
            // Another meter cannot fund the limb writer or receive its storage.
            let mut peer = Budget::new(&Policy::default());
            assert!(matches!(
                code.limbs(&host, &mut peer, CAPACITY, |_, _| unreachable!()),
                Err(Fault::InvalidState)
            ));
            assert_eq!(peer.used(Resource::CompileWork), 0);
            let refusal = code
                .limbs(&host, &mut memory, CAPACITY, |bytes, _| {
                    bytes.fill(0xab);
                    Err(Fault::Host(io::ErrorKind::PermissionDenied.into()))
                })
                .unwrap_err();
            assert!(matches!(refusal, Fault::Host(_)));
            let cause = refusal
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap();
            assert_eq!(cause.kind(), io::ErrorKind::PermissionDenied);

            let overflow = code.limbs(&host, &mut memory, CAPACITY, |bytes, _| {
                assert!(bytes.iter().all(|&byte| byte == 0));
                bytes.fill(0x80);
                Ok(usize::MAX)
            });
            assert!(matches!(overflow, Err(Fault::Overflow)));

            let too_long = code.limbs(&host, &mut memory, CAPACITY, |bytes, _| {
                assert!(bytes.iter().all(|&byte| byte == 0));
                bytes.fill(0xff);
                Ok(bytes.len() / 4 + 1)
            });
            assert!(matches!(
                too_long,
                Err(Fault::Bytecode(BytecodeError::Constant))
            ));

            let limbs = code
                .limbs(&host, &mut memory, CAPACITY, |bytes, _| {
                    bytes[..8].copy_from_slice(&0x1_0000_0007_u64.to_le_bytes());
                    Ok(2)
                })
                .unwrap();
            assert_eq!(limbs.start, 1);
            assert_eq!(
                memory.used(Resource::CompileWork),
                4 * usize::try_from(CAPACITY).unwrap()
            );
            let constant = code.constant(Constant::BigInt(limbs)).unwrap();
            code.emit(Instruction::LoadConstant {
                dst: Register(0),
                constant,
            })
            .unwrap();
            code.emit(RETURN).unwrap();
            let program = ready(code.finish(&host, &mut memory)).unwrap();
            assert_eq!(program.limbs(limbs).unwrap(), [7, 1].map(u32::to_le_bytes));
            let mut pool = program
                .text(Text {
                    start: 0,
                    len: 1 + 2 * CAPACITY,
                })
                .unwrap();
            assert_eq!(pool.next(), Some(0xd800));
            assert!(pool.skip(4).all(|unit| unit == 0));
        }
        host.assert_released(&budget);
    }
}

/// Cancellation at the last limb write wins over a representable excess
/// length and stays terminal even after the host clears its signal.
#[test]
fn cancellation_before_limb_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        {
            let (mut code, mut memory) = ready(Builder::with_text(
                &host,
                &mut budget,
                "",
                CompileOptions::default(),
                TINY,
                2,
            ))
            .unwrap();
            code.emit(RETURN).unwrap();
            let result = code.limbs(&host, &mut memory, 1, |bytes, _| {
                bytes.fill(0xff);
                host.cancelled.store(true, Relaxed);
                Ok(2)
            });
            assert!(matches!(result, Err(Fault::Cancelled)));
            host.cancelled.store(false, Relaxed);
            assert!(matches!(
                ready(code.finish(&host, &mut memory)),
                Err(Fault::Cancelled)
            ));
        }
        assert_eq!(budget.used(Resource::CompileWork), 1);
        host.assert_released(&budget);
    }
}

/// A sibling with the same layout cannot verify a stopped payer's image.
#[test]
fn verification_rejoins_the_payer() {
    let host = Storage::default();
    let mut original = Budget::new(&Policy::default());
    let mut sibling = Budget::new(&Policy::default());
    let (mut first, mut paid) = ready(host.builder(&mut original, TINY)).unwrap();
    let (mut second, mut peer) = ready(host.builder(&mut sibling, TINY)).unwrap();
    first.emit(RETURN).unwrap();
    second.emit(RETURN).unwrap();
    host.cancelled.store(true, Relaxed);
    assert!(paid.poll(&host).is_err());
    host.cancelled.store(false, Relaxed);
    let used = peer.used(Resource::MemoryBytes);
    let attempt = ready(first.finish(&host, &mut peer));
    assert!(matches!(attempt, Err(Fault::InvalidState)));
    assert_eq!(peer.used(Resource::MemoryBytes), used);
    drop(ready(second.finish(&host, &mut peer)).unwrap());
    drop((paid, peer));
    host.assert_released(&original);
    host.assert_released(&sibling);
}

/// Refunding even one byte of the pending body prevents publication.
#[test]
fn verification_requires_the_live_image_charge() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut builder, mut memory) = ready(host.builder(&mut budget, TINY)).unwrap();
    builder.emit(RETURN).unwrap();
    memory.shrink::<io::Error>(1).unwrap();
    assert!(matches!(
        ready(builder.finish(&host, &mut memory)),
        Err(Fault::InvalidState)
    ));
    drop(memory);
    host.assert_released(&budget);
    host.verify_one(&mut budget, 1).unwrap();
    host.assert_released(&budget);
}

/// A later literal writer shares work credit but cannot release a program
/// that remains readable after its own partial image is discarded.
#[test]
fn limb_writer_keeps_the_earlier_image_charged() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut code, mut memory) = ready(host.builder(&mut budget, TINY)).unwrap();
    code.emit(RETURN).unwrap();
    let first = ready(code.finish(&host, &mut memory)).unwrap();
    memory.keep();
    {
        let (mut code, mut memory) = ready(Builder::with_text(
            &host,
            &mut budget,
            include_str!("verification_cases/limb_writer.raw.js"),
            CompileOptions::default(),
            layout(1, 1, 2),
            2,
        ))
        .unwrap();
        let before = memory.used(Resource::CompileWork);
        code.limbs(&host, &mut memory, 1, |bytes, mut work| {
            work.step().map_err(jillclimb_policy::Stop::fault)?;
            bytes.copy_from_slice(&13u32.to_le_bytes());
            Ok(1)
        })
        .unwrap();
        // One initialization and one conversion step.
        assert_eq!(memory.used(Resource::CompileWork), before + 2);
    }
    assert!(first.instruction(Target(0)).is_some());
    assert_eq!(budget.used(Resource::MemoryBytes), first.byte_len());
}
