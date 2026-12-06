//! Adversarial verification through the typed bytecode construction boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytecode::{
    BinaryOp, Builder, CodeHost, CompileOptions, Constant, ConstantId, Instruction, Layout,
    Register, Target, UnaryOp,
};
use policy::{Budget, Fault, Host, Limit, Policy, Reservation, Resource};

const RETURN: Instruction = Instruction::Return { src: Register(0) };
const TINY: Layout = layout(1, 0, 1);

#[derive(Default)]
struct Storage {
    mode: Mode,
    cancelled: Cell<bool>,
    token: Rc<()>,
    requests: Cell<usize>,
}

impl Storage {
    async fn builder<'a>(
        &self,
        budget: &'a mut Budget,
        layout: Layout,
    ) -> Result<(Builder<Buffer>, Reservation<'a>), Fault<io::Error>> {
        Builder::new(self, budget, "", CompileOptions::default(), layout).await
    }

    fn verify_one(&self, budget: &mut Budget, registers: u32) -> Result<usize, Fault<io::Error>> {
        let layout = Layout { registers, ..TINY };
        let (mut code, mut guard) = ready(self.builder(budget, layout))?;
        code.emit(RETURN).unwrap();
        let program = code.finish(self, &mut guard)?;
        assert_eq!(guard.used(Resource::MemoryBytes), program.byte_len());
        Ok(program.byte_len())
    }

    fn assert_released(&self, budget: &Budget) {
        assert_eq!(Rc::strong_count(&self.token), 1);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

impl Host for Storage {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Buffer;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Buffer, Self::Error> {
        self.requests.set(self.requests.get() + 1);
        if self.mode == Mode::Refuse {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        assert!(bytes <= 1_048_576, "unexpected request of {bytes} bytes");
        let buffer = Buffer {
            bytes: vec![0xff; bytes + usize::from(self.mode == Mode::Oversized)],
            mode: self.mode,
            _token: Rc::clone(&self.token),
        };
        if self.mode == Mode::Suspend {
            let mut pending = true;
            poll_fn(|cx| {
                if pending {
                    pending = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        Ok(buffer)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Normal,
    ShortRead,
    ShortWrite,
    Oversized,
    Refuse,
    Suspend,
}

struct Buffer {
    bytes: Vec<u8>,
    mode: Mode,
    _token: Rc<()>,
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        let len = self.bytes.len() - usize::from(self.mode == Mode::ShortRead);
        &self.bytes[..len]
    }
}

impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        let len = self.bytes.len() - usize::from(self.mode == Mode::ShortWrite);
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
            Instruction::Return { src: operand },
        ] {
            let mut budget = Budget::new(&Policy::permissive());
            let (mut code, mut guard) = ready(host.builder(&mut budget, layout)).unwrap();
            code.constant(Constant::Null).unwrap();
            code.emit(RETURN).unwrap();
            code.emit(instruction).unwrap();
            code.emit(RETURN).unwrap();
            let program = code.finish(&host, &mut guard);
            if index == 0 {
                let program = program.unwrap();
                assert_eq!(program.instruction(Target(1)), Some(instruction));
            } else {
                assert!(
                    matches!(program, Err(Fault::InvalidState)),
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
    for (layout, instruction) in [
        (layout(1, 1, 1), RETURN),
        (layout(1, 0, 2), RETURN),
        (TINY, fallthrough),
    ] {
        let mut budget = Budget::new(&Policy::permissive());
        let (mut code, mut guard) = ready(host.builder(&mut budget, layout)).unwrap();
        code.emit(instruction).unwrap();
        assert!(code.finish(&host, &mut guard).is_err());
        drop(guard);
        host.assert_released(&budget);
    }
}

/// Impossible and over-budget layouts must fail before requesting backing storage.
#[test]
fn layout_preflight() {
    let host = Storage::default();
    for layout in [
        layout(0, 0, 1),
        layout(1, 0, 0),
        layout(1, u32::MAX, 1),
        layout(1, 0, u32::MAX),
    ] {
        let mut budget = Budget::new(&Policy::default());
        assert!(ready(host.builder(&mut budget, layout)).is_err());
    }
    assert_eq!(host.requests.get(), 0);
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
    for (resource, needed) in [
        (Resource::VerifyWork, 18),
        (Resource::BytecodeBytes, bytes),
        (Resource::MemoryBytes, bytes),
        (Resource::HostOperations, 1),
    ] {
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

/// Dropping a pending request or cancelling before it resumes releases partial storage.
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
                assert_eq!(Rc::strong_count(&host.token), 2);
                if resume {
                    host.cancelled.set(true);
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
