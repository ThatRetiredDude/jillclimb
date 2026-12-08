//! Exercise verifier scratch through real emission and restore.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{
    BinaryOp, Builder, BytecodeError, CodeHost, CodeMigrationError, CodeRecord, CodeStep,
    CodeUpgrade, CompileOptions, Condition, Constant, Function, FunctionKind, Instruction, Layout,
    PatternHost, PatternSlot, Program, Register, Sections, Target, Text, VerificationSlot,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{Atom, Decoder, Encoder, Reader, SnapshotError, Writer};

const R: Register = Register(0);
const ENTER: Instruction = Instruction::EnterScope;
const LEAVE: Instruction = Instruction::LeaveScope;
const RET: Instruction = Instruction::Return { src: R };
const THROW: Instruction = Instruction::Throw { src: R };
const BLOCK: [Instruction; 3] = [ENTER, LEAVE, RET];

#[derive(Default)]
struct Storage {
    cancelled: Arc<AtomicBool>,
    requests: AtomicUsize,
    mode: Mutex<Mode>,
}

impl Storage {
    async fn assemble(
        &self,
        budget: &mut Budget,
        operations: &[Instruction],
        function: Option<FunctionKind>,
    ) -> Result<Program<Vec<u8>>, Fault<io::Error>> {
        let layout = Layout {
            registers: 1,
            constants: 0,
            instructions: u32::try_from(operations.len()).unwrap(),
        };
        let sections = Sections {
            functions: u32::from(function.is_some()),
            ..Sections::default()
        };
        let (mut code, mut memory) = Builder::with_sections(
            self,
            budget,
            "",
            CompileOptions::default(),
            layout,
            sections,
        )
        .await?;
        if let Some(kind) = function {
            code.function(Function {
                entry: Target(1),
                kind,
                registers: 1,
                strict: false,
                length: 0,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
        }
        for &op in operations {
            code.emit(op).unwrap();
        }
        let program = code.finish(self, &mut memory).await?;
        assert_eq!(memory.used(Resource::HostOperations), 0);
        assert_eq!(memory.used(Resource::MemoryBytes), program.byte_len());
        memory.keep();
        Ok(program)
    }

    async fn literals(
        &self,
        budget: &mut Budget,
        unit: u16,
        copies: u32,
    ) -> Result<Program<Vec<u8>>, Fault<io::Error>> {
        let layout = Layout {
            registers: 1,
            constants: 2,
            instructions: copies + 2,
        };
        let (mut code, mut memory) =
            Builder::with_text(self, budget, "", CompileOptions::default(), layout, 2).await?;
        code.unit(unit).unwrap();
        code.unit(u16::from(b'u')).unwrap();
        let pattern = code
            .constant(Constant::String(Text { start: 0, len: 1 }))
            .unwrap();
        let flags = code
            .constant(Constant::String(Text { start: 1, len: 1 }))
            .unwrap();
        code.emit(RET).unwrap();
        for _ in 0..copies {
            code.emit(Instruction::RegExp {
                dst: R,
                pattern,
                flags,
            })
            .unwrap();
        }
        code.emit(RET).unwrap();
        let program = code.finish(self, &mut memory).await?;
        assert_eq!(memory.used(Resource::MemoryBytes), program.byte_len());
        memory.keep();
        Ok(program)
    }

    async fn request<T>(&self, count: usize) -> io::Result<Slots<T>>
    where
        T: Default,
    {
        self.requests.fetch_add(1, Relaxed);
        let mode = *self.mode.lock().unwrap();
        let len = match mode {
            Mode::Short => count - 1,
            Mode::Long | Mode::Offset | Mode::Grow => count + 1,
            Mode::Refuse => return Err(io::ErrorKind::PermissionDenied.into()),
            Mode::Normal | Mode::Pause | Mode::Shrink | Mode::CancelOnDrop => count,
        };
        let mut rows = Vec::new();
        rows.try_reserve_exact(len).map_err(io::Error::other)?;
        rows.resize_with(len, T::default);
        let slots = Slots {
            rows,
            mode,
            admitted: false,
            cancelled: Arc::clone(&self.cancelled),
        };
        if mode == Mode::Pause {
            poll_fn(|_| {
                if *self.mode.lock().unwrap() == Mode::Pause {
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        Ok(slots)
    }

    fn released(&self, budget: &Budget) {
        assert_eq!(Arc::strong_count(&self.cancelled), 1);
        assert_eq!(budget.used(Resource::HostOperations), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

impl Host for Storage {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl PatternHost for Storage {
    type PatternBuffer = Slots<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> io::Result<Self::PatternBuffer> {
        self.request(count).await
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Vec<u8>;
    type VerificationSlots = Slots<VerificationSlot>;

    async fn bytecode_buffer(&self, count: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(count).map_err(io::Error::other)?;
        bytes.resize(count, 0xff);
        Ok(bytes)
    }

    async fn verification_slots(&self, count: usize) -> io::Result<Self::VerificationSlots> {
        self.request(count).await
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Normal,
    Short,
    Long,
    Offset,
    Grow,
    Shrink,
    Refuse,
    Pause,
    CancelOnDrop,
}

struct Slots<T> {
    rows: Vec<T>,
    mode: Mode,
    admitted: bool,
    cancelled: Arc<AtomicBool>,
}

impl<T> Slots<T> {
    /// Hide one row before or after the admission pair borrows the same range.
    fn view_end(&self) -> usize {
        let hide = (self.mode == Mode::Grow && !self.admitted)
            || (self.mode == Mode::Shrink && self.admitted);
        self.rows.len() - usize::from(hide)
    }
}

impl<T> AsRef<[T]> for Slots<T> {
    fn as_ref(&self) -> &[T] {
        &self.rows[usize::from(self.mode == Mode::Offset)..self.view_end()]
    }
}

impl<T> AsMut<[T]> for Slots<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let end = self.view_end() - usize::from(self.mode == Mode::Offset);
        self.admitted = true;
        &mut self.rows[..end]
    }
}

impl<T> Drop for Slots<T> {
    fn drop(&mut self) {
        if self.mode == Mode::CancelOnDrop {
            self.cancelled.store(true, Relaxed);
        }
    }
}

struct Stream(Vec<Atom>);
impl Writer for Stream {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push(atom);
        Ok(())
    }
}
struct Input<'a>(std::slice::Iter<'a, Atom>);
impl Reader for Input<'_> {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.next().copied())
    }
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension")
    };
    result
}

fn jump(target: u32) -> Instruction {
    Instruction::Jump {
        target: Target(target),
    }
}
fn branch(target: u32) -> Instruction {
    Instruction::Branch {
        test: R,
        when: Condition::Truthy,
        target: Target(target),
    }
}
fn handler(target: u32, scopes: u32) -> Instruction {
    Instruction::Handler {
        dst: R,
        target: Target(target),
        scopes,
    }
}

fn accepts(ops: &[Instruction], function: Option<FunctionKind>) -> bool {
    let storage = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    match ready(storage.assemble(&mut budget, ops, function)) {
        Ok(_) => true,
        Err(Fault::Bytecode(BytecodeError::ControlFlow)) => {
            storage.released(&budget);
            false
        }
        Err(fault) => panic!("unexpected error {fault}"),
    }
}

/// Joins agree on lexical depth, including back edges. A frame may return
/// with scopes still active, and unreachable cleanup cannot underflow it.
#[test]
fn scope_paths() {
    let clone = Instruction::CloneScope;
    for ops in [
        &[ENTER, clone, LEAVE, RET][..],
        &[ENTER, RET, LEAVE, LEAVE, RET],
        &[jump(2), LEAVE, RET],
        &[ENTER, LEAVE, jump(0)],
        &[branch(3), ENTER, LEAVE, RET],
    ] {
        assert!(accepts(ops, None), "{ops:?}");
    }
    for ops in [
        &[LEAVE, RET][..],
        &[clone, RET],
        &[ENTER, jump(0)],
        &[branch(2), ENTER, RET],
        &[ENTER, LEAVE, branch(1), RET],
        &[jump(2), ENTER, LEAVE, RET],
    ] {
        assert!(!accepts(ops, None), "{ops:?}");
    }
}

/// Even a skipped handler protects instructions before its target. The
/// nearest active handler receives the depth after guest unwinding.
#[test]
fn exceptional_edges() {
    assert!(accepts(
        &[ENTER, handler(4, 1), ENTER, THROW, LEAVE, RET],
        None
    ));
    assert!(!accepts(
        &[ENTER, handler(4, 0), ENTER, THROW, LEAVE, RET],
        None
    ));
    assert!(!accepts(&[jump(2), handler(3, 1), THROW, RET], None));
    assert!(!accepts(&[jump(1), handler(3, 1), THROW, RET], None));
    assert!(!accepts(
        &[ENTER, handler(5, 0), branch(5), ENTER, THROW, RET],
        None
    ));
    let enter_with = Instruction::EnterWith { object: R };
    assert!(accepts(&[handler(3, 0), enter_with, RET, RET], None));
    assert!(!accepts(
        &[handler(3, 0), enter_with, RET, LEAVE, RET],
        None
    ));
}

/// After a labelled exit unwinds, finally dispatch compares tags using
/// strict equality without a guest throw. Coercive comparisons can throw.
#[test]
fn abrupt_transfer() {
    for (op, valid) in [
        (BinaryOp::StrictEqual, true),
        (BinaryOp::StrictNotEqual, true),
        (BinaryOp::Equal, false),
    ] {
        let compare = Instruction::Binary {
            dst: R,
            left: R,
            right: R,
            op,
        };
        assert_eq!(
            accepts(
                &[ENTER, handler(5, 1), LEAVE, compare, jump(6), RET, RET],
                None
            ),
            valid
        );
    }
}

/// Normal, returned and thrown resumes retain or unwind the same lexical
/// depth. Each function begins with its own independent frame base.
#[test]
fn resumptions() {
    let body = |parameter_expressions| Instruction::EnterBody {
        parameter_expressions,
    };
    let normal = Some(FunctionKind::Normal);
    assert!(accepts(&[RET, body(true), LEAVE, RET], normal));
    assert!(!accepts(&[RET, body(false), LEAVE, RET], normal));
    let generator = Some(FunctionKind::Generator);
    let start = Instruction::GeneratorStart;
    for suspend in [
        Instruction::Yield {
            dst: R,
            src: R,
            returned: Target(5),
        },
        Instruction::YieldResult {
            dst: R,
            src: R,
            returned: Target(5),
        },
    ] {
        assert!(accepts(
            &[RET, start, ENTER, suspend, RET, LEAVE, RET],
            generator
        ));
        assert!(!accepts(
            &[RET, start, ENTER, suspend, LEAVE, RET],
            generator
        ));
    }
}

/// Invalid, changing and disjoint slice views and typed refusal release
/// both the program and temporary worklist. An intact budget may retry.
#[test]
fn refused_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        for mode in [
            Mode::Short,
            Mode::Long,
            Mode::Offset,
            Mode::Shrink,
            Mode::Grow,
            Mode::Refuse,
        ] {
            let mut budget = Budget::new(&policy);
            *host.mode.lock().unwrap() = mode;
            let result = ready(host.assemble(&mut budget, &BLOCK, None));
            if mode == Mode::Refuse {
                assert!(
                    matches!(result, Err(Fault::Host(error)) if error.kind()==io::ErrorKind::PermissionDenied)
                );
            } else {
                assert!(matches!(result, Err(Fault::Capacity)));
            }
            host.released(&budget);
            *host.mode.lock().unwrap() = Mode::Normal;
            let program = ready(host.assemble(&mut budget, &BLOCK, None)).unwrap();
            assert_eq!(program.verify_work(), 10);
            assert_eq!(budget.used(Resource::VerifyWork), 17);
        }
    }
}

/// A pending storage request can resume, be dropped, or observe terminal
/// cancellation. Dropping completed scratch also gets a cancellation check.
#[test]
fn suspended_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut cx = Context::from_waker(Waker::noop());
        *host.mode.lock().unwrap() = Mode::Pause;
        {
            let mut request = pin!(host.assemble(&mut budget, &BLOCK, None));
            assert!(request.as_mut().poll(&mut cx).is_pending());
            assert_eq!(Arc::strong_count(&host.cancelled), 2);
        }
        host.released(&budget);
        {
            let mut request = pin!(host.assemble(&mut budget, &BLOCK, None));
            assert!(request.as_mut().poll(&mut cx).is_pending());
            *host.mode.lock().unwrap() = Mode::Normal;
            assert!(matches!(request.poll(&mut cx), Poll::Ready(Ok(_))));
        }
        assert_eq!(budget.used(Resource::VerifyWork), 17);
        let mut budget = Budget::new(&policy);
        *host.mode.lock().unwrap() = Mode::Pause;
        {
            let mut request = pin!(host.assemble(&mut budget, &BLOCK, None));
            assert!(request.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert!(matches!(
                request.poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        host.released(&budget);
        host.cancelled.store(false, Relaxed);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        let mut budget = Budget::new(&policy);
        *host.mode.lock().unwrap() = Mode::CancelOnDrop;
        assert!(matches!(
            ready(host.assemble(&mut budget, &BLOCK, None)),
            Err(Fault::Cancelled)
        ));
        host.released(&budget);
    }
}

/// Scope analysis consumes work and temporary memory in both presets.
/// A narrower executing policy must also admit the recomputed work cost.
#[test]
fn scope_quotas() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        ready(host.assemble(&mut Budget::new(&policy), &[jump(0)], None)).unwrap();
        assert_eq!(host.requests.load(Relaxed), 0);
        let program = ready(host.assemble(&mut Budget::new(&policy), &BLOCK, None)).unwrap();
        assert_eq!(host.requests.load(Relaxed), 1);
        let peak = program.byte_len() + BLOCK.len() * size_of::<VerificationSlot>();
        for (resource, maximum) in [
            (Resource::VerifyWork, program.verify_work()),
            (Resource::MemoryBytes, peak),
        ] {
            let mut policy = policy.clone();
            for limit in [0, maximum - 1, maximum, maximum + 1] {
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let result = ready(host.assemble(&mut budget, &BLOCK, None));
                if limit < maximum {
                    assert!(matches!(result,Err(Fault::Exhausted(r)) if r==resource));
                    host.released(&budget);
                    assert!(matches!(budget.check(&host),Err(Fault::Exhausted(r)) if r==resource));
                } else {
                    let code = result.unwrap();
                    assert_eq!(budget.used(Resource::MemoryBytes), code.byte_len());
                }
                if resource == Resource::VerifyWork {
                    assert_eq!(
                        program.admit(&host, &mut Budget::new(&policy)).is_ok(),
                        limit >= maximum
                    );
                }
            }
        }
    }
}

/// Restoring a program reserves scratch alongside all live image bytes.
/// The decoder cannot authorize extra memory or waive structural checks.
#[test]
fn restore_worklist() {
    let host = Storage::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut original = Budget::new(&policy);
        let program = ready(host.assemble(&mut original, &BLOCK, None)).unwrap();
        let peak = program.byte_len() + BLOCK.len() * size_of::<VerificationSlot>();
        let mut stream = Stream(vec![]);
        let mut out = Encoder::new(&host, &mut stream, &original, 1).unwrap();
        program.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        for limit in [peak - 1, peak] {
            let mut policy = policy.clone();
            policy.set(Resource::MemoryBytes, Limit::Finite(limit));
            let mut input = Input(stream.0.iter());
            let (mut decoder, mut budget) =
                Decoder::new(&host, &mut input, &checkpoint, &policy, 1).unwrap();
            {
                let result = ready(Program::read_snapshot(&host, &mut budget, &mut decoder));
                if limit == peak {
                    let (code, memory) = result.unwrap();
                    assert_eq!(code.verify_work(), program.verify_work());
                    assert_eq!(memory.used(Resource::MemoryBytes), code.byte_len());
                    decoder.finish().unwrap();
                } else {
                    assert!(matches!(
                        result,
                        Err(SnapshotError::Fault(Fault::Exhausted(
                            Resource::MemoryBytes
                        )))
                    ));
                }
            }
            host.released(&budget);
        }
        let mut input = Input(stream.0.iter());
        let (mut decoder, mut budget) =
            Decoder::new(&host, &mut input, &checkpoint, &policy, 1).unwrap();
        *host.mode.lock().unwrap() = Mode::Pause;
        {
            let pending = pin!(Program::read_snapshot(&host, &mut budget, &mut decoder));
            assert!(
                pending
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        host.released(&budget);
        *host.mode.lock().unwrap() = Mode::Normal;
    }
}

/// Even dead literals that share a pool range each pay the full read and
/// grammar cost. The worklist is reused and stricter admission sees the cost.
#[test]
fn shared_patterns() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut costs = Vec::new();
        for copies in 0..=3 {
            let mut budget = Budget::new(&policy);
            let code = ready(host.literals(&mut budget, 0xd800, copies)).unwrap();
            let cost = code.verify_work();
            costs.push(cost);
            assert_eq!(host.requests.load(Relaxed), copies as usize);
            assert_eq!(budget.used(Resource::VerifyWork), cost);
            let mut narrower = policy.clone();
            narrower.set(Resource::VerifyWork, Limit::Finite(cost - 1));
            assert!(matches!(
                code.admit(&host, &mut Budget::new(&narrower)),
                Err(Fault::Exhausted(Resource::VerifyWork))
            ));
        }
        // Two instruction scans and two operand units precede grammar work.
        assert!(costs[2] - costs[1] > 4);
        assert_eq!(costs[3] - costs[2], costs[2] - costs[1]);
    }
}

/// A disjoint or resized pattern buffer fails before parsing. Releasing
/// scratch after a malformed literal must still latch host cancellation.
#[test]
fn pattern_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        for mode in [Mode::Offset, Mode::Shrink, Mode::Grow] {
            *host.mode.lock().unwrap() = mode;
            assert!(matches!(
                ready(host.literals(&mut budget, 0xd800, 1)),
                Err(Fault::Capacity)
            ));
            host.released(&budget);
        }
        *host.mode.lock().unwrap() = Mode::Normal;
        let program = ready(host.literals(&mut budget, 0xd800, 1)).unwrap();
        assert_eq!(program.layout().instructions, 3);
        drop(program);
        let mut budget = Budget::new(&policy);
        *host.mode.lock().unwrap() = Mode::CancelOnDrop;
        assert!(matches!(
            ready(host.literals(&mut budget, u16::from(b'['), 1)),
            Err(Fault::Cancelled)
        ));
        host.released(&budget);
        host.cancelled.store(false, Relaxed);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    }
}

/// Restore must reverify the actual literal payload, even when the declared
/// work, version, operand ranges, and source are unchanged.
#[test]
fn restored_literals() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut original = Budget::new(&policy);
        let code = ready(host.literals(&mut original, u16::from(b'z'), 2)).unwrap();
        let mut stream = Stream(vec![]);
        let mut out = Encoder::new(&host, &mut stream, &original, 1).unwrap();
        code.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let pool = [b'z', 0, b'u', 0].map(Atom::U8);
        let start = stream
            .0
            .windows(pool.len())
            .position(|p| p == pool)
            .unwrap();
        for (body, flags) in [(b'z', b'u'), (b'[', b'u'), (b'z', b'q')] {
            stream.0[start] = Atom::U8(body);
            stream.0[start + 2] = Atom::U8(flags);
            let mut input = Input(stream.0.iter());
            let (mut decoder, mut budget) =
                Decoder::new(&host, &mut input, &checkpoint, &policy, 1).unwrap();
            {
                let result = ready(Program::read_snapshot(&host, &mut budget, &mut decoder));
                if (body, flags) == (b'z', b'u') {
                    let (imported, _memory) = result.unwrap();
                    assert_eq!(code.verify_work(), imported.verify_work());
                    decoder.finish().unwrap();
                } else {
                    assert!(matches!(
                        result,
                        Err(SnapshotError::Fault(Fault::Bytecode(
                            BytecodeError::Pattern
                        )))
                    ));
                }
            }
            host.released(&budget);
        }
    }
}

/// Thousands of nested handler and scope entries take linear metered work
/// on the same small native stack as a single entry.
#[test]
fn nested_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let n = 16_384;
            let mut code = Vec::new();
            for depth in 0..n {
                code.push(ENTER);
                code.push(handler(2 * n + 1, depth));
            }
            code.extend([THROW, RET]);
            let host = Storage::default();
            let program =
                ready(host.assemble(&mut Budget::new(&Policy::default()), &code, None)).unwrap();
            assert_eq!(program.verify_work(), 1 + 3 * code.len() + n as usize);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A syntactically valid yield beyond every return has no resumable depth.
/// Both return and ordinary resume edges carry the original lexical depth.
#[test]
fn verified_resume_depths() {
    let host = Storage::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let suspend = |pc| Instruction::Yield {
        dst: R,
        src: R,
        returned: Target(pc),
    };
    let ops = [
        RET,
        Instruction::GeneratorStart,
        ENTER,
        suspend(5),
        RET,
        LEAVE,
        RET,
        suspend(9),
        RET,
        RET,
    ];
    let code = ready(host.assemble(&mut budget, &ops, Some(FunctionKind::Generator))).unwrap();
    let mut stream = Stream(Vec::new());
    let checkpoint = Encoder::new(&host, &mut stream, &budget, 1)
        .unwrap()
        .finish()
        .unwrap();
    let mut reader = Input(stream.0.iter());
    let (mut input, mut isolated) =
        Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
    for (pc, expected) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 1), (6, 0)] {
        let observed =
            ready(code.snapshot_depth(&host, &mut isolated, &mut input, Target(pc))).unwrap();
        assert_eq!(observed, expected);
        host.released(&isolated);
    }
    for pc in [7, 8, 9, 10, u32::MAX] {
        assert!(matches!(
            ready(code.snapshot_depth(&host, &mut isolated, &mut input, Target(pc))),
            Err(SnapshotError::Invalid)
        ));
        host.released(&isolated);
    }
    input.finish().unwrap();
}

/// Verifying a restored cursor uses the original policy and actual scratch
/// capacity. No successful, refused or interrupted check leaves a live charge.
#[test]
fn metered_resume_depths() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut original = Budget::new(&policy);
        let program = ready(host.assemble(&mut original, &BLOCK, None)).unwrap();
        let mut stream = Stream(Vec::new());
        let checkpoint = Encoder::new(&host, &mut stream, &original, 1)
            .unwrap()
            .finish()
            .unwrap();
        for (resource, units) in [
            (
                Resource::MemoryBytes,
                BLOCK.len() * size_of::<VerificationSlot>(),
            ),
            (Resource::SnapshotWork, 1 + BLOCK.len() * 2),
            (Resource::HostOperations, 1),
        ] {
            for limit in [units - 1, units, units + 1] {
                let mut ceiling = policy.clone();
                ceiling.set(resource, Limit::Finite(limit));
                let mut reader = Input(stream.0.iter());
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut reader, &checkpoint, &ceiling, 1).unwrap();
                let result =
                    ready(program.snapshot_depth(&host, &mut budget, &mut input, Target(1)));
                if limit < units {
                    assert!(
                        matches!(result,Err(SnapshotError::Fault(Fault::Exhausted(r))) if r==resource)
                    );
                } else {
                    assert_eq!(result.unwrap(), 1);
                    input.finish().unwrap();
                }
                host.released(&budget);
            }
        }
        for mode in [
            Mode::Refuse,
            Mode::Short,
            Mode::Long,
            Mode::Offset,
            Mode::CancelOnDrop,
        ] {
            *host.mode.lock().unwrap() = mode;
            let mut reader = Input(stream.0.iter());
            let (mut input, mut budget) =
                Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
            let result = ready(program.snapshot_depth(&host, &mut budget, &mut input, Target(1)));
            if mode == Mode::Refuse {
                assert!(
                    matches!(result,Err(SnapshotError::Fault(Fault::Host(error))) if error.kind()==io::ErrorKind::PermissionDenied)
                );
            } else if mode == Mode::CancelOnDrop {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Cancelled))
                ));
                host.cancelled.store(false, Relaxed);
            } else {
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
            }
            host.released(&budget);
        }
        *host.mode.lock().unwrap() = Mode::Pause;
        let mut reader = Input(stream.0.iter());
        let (mut input, mut budget) =
            Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
        {
            let task = pin!(program.snapshot_depth(&host, &mut budget, &mut input, Target(1)));
            assert!(
                task.poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        host.released(&budget);
        *host.mode.lock().unwrap() = Mode::Normal;
        assert_eq!(
            ready(program.snapshot_depth(&host, &mut budget, &mut input, Target(1))).unwrap(),
            1
        );
        host.released(&budget);
    }
}

/// A parked-frame check uses separate snapshot and storage budgets. A
/// cancellation in scratch cleanup must leave the first terminal cause intact.
#[test]
fn resume_depth_exhaustion_precedes_cancellation_on_drop() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut original = Budget::new(&policy);
        let program = ready(host.assemble(&mut original, &BLOCK, None)).unwrap();
        let mut stream = Stream(Vec::new());
        let checkpoint = Encoder::new(&host, &mut stream, &original, 1)
            .unwrap()
            .finish()
            .unwrap();
        let units = 1 + 2 * BLOCK.len();
        for (mode, limit) in [
            (Mode::CancelOnDrop, units - 1),
            (Mode::CancelOnDrop, units),
            (Mode::Normal, units),
        ] {
            *host.mode.lock().unwrap() = mode;
            let mut ceiling = policy.clone();
            ceiling.set(Resource::SnapshotWork, Limit::Finite(limit));
            let mut reader = Input(stream.0.iter());
            let (mut input, mut budget) =
                Decoder::new(&host, &mut reader, &checkpoint, &ceiling, 1).unwrap();
            let result = ready(program.snapshot_depth(&host, &mut budget, &mut input, Target(1)));
            host.released(&budget);
            if mode == Mode::CancelOnDrop {
                assert!(host.cancelled.swap(false, Relaxed));
                assert_eq!(budget.status::<Infallible>(), Err(Fault::Cancelled));
                if limit < units {
                    assert!(matches!(
                        input.work(0),
                        Err(SnapshotError::Fault(Fault::Exhausted(
                            Resource::SnapshotWork
                        )))
                    ));
                    assert!(
                        matches!(
                            result,
                            Err(SnapshotError::Fault(Fault::Exhausted(
                                Resource::SnapshotWork
                            )))
                        ),
                        "{result:?}"
                    );
                } else {
                    assert!(matches!(
                        result,
                        Err(SnapshotError::Fault(Fault::Cancelled))
                    ));
                }
            } else {
                assert_eq!(result.unwrap(), 1);
                input.finish().unwrap();
            }
        }
    }
}

/// An incorrect recorded cost is corrupt bytecode. A genuine host limit
/// remains exhaustion. Neither failure publishes code or retains scratch.
#[test]
fn recorded_verification_work_is_not_authority() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let compiled = ready(host.assemble(&mut Budget::new(&policy), &BLOCK, None)).unwrap();
        let mut original = Budget::new(&policy);
        let (code, memory) = ready(compiled.duplicate(&host, &mut original)).unwrap();
        memory.keep();
        let mut stream = Stream(vec![]);
        let mut out = Encoder::new(&host, &mut stream, &original, 1).unwrap();
        code.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let payload = stream.0.len() - code.byte_len();
        let work = u64::try_from(code.verify_work()).unwrap();
        assert_eq!(stream.0[payload - 1], Atom::U64(work));
        for (at, replacement, expected) in [
            (payload - 1, Atom::U64(0), BytecodeError::WorkMismatch),
            (
                payload - 1,
                Atom::U64(work - 1),
                BytecodeError::WorkMismatch,
            ),
            (
                payload - 1,
                Atom::U64(work + 1),
                BytecodeError::WorkMismatch,
            ),
            (payload, Atom::U8(255), BytecodeError::Encoding),
        ] {
            let prior = std::mem::replace(&mut stream.0[at], replacement);
            let mut input = Input(stream.0.iter());
            let (mut decoder, mut budget) =
                Decoder::new(&host, &mut input, &checkpoint, &policy, 1).unwrap();
            let error = ready(Program::read_snapshot(&host, &mut budget, &mut decoder))
                .err()
                .unwrap();
            assert!(
                matches!(error, SnapshotError::Fault(Fault::Bytecode(cause)) if cause == expected)
            );
            let cause = std::error::Error::source(&error).unwrap().source().unwrap();
            assert_eq!(cause.downcast_ref::<BytecodeError>(), Some(&expected));
            assert_eq!(error.to_string(), expected.to_string());
            host.released(&budget);
            stream.0[at] = prior;
        }
        for ceiling in [code.verify_work() - 1, code.verify_work()] {
            let mut restricted = policy.clone();
            restricted.set(Resource::VerifyWork, Limit::Finite(ceiling));
            let mut input = Input(stream.0.iter());
            let (mut decoder, mut budget) =
                Decoder::new(&host, &mut input, &checkpoint, &restricted, 1).unwrap();
            {
                let restored = ready(Program::read_snapshot(&host, &mut budget, &mut decoder));
                if ceiling < code.verify_work() {
                    assert!(matches!(
                        restored,
                        Err(SnapshotError::Fault(Fault::Exhausted(Resource::VerifyWork)))
                    ));
                } else {
                    let (image, _memory) = restored.unwrap();
                    assert_eq!(image.verify_work(), code.verify_work());
                    decoder.finish().unwrap();
                }
            }
            host.released(&budget);
        }
    }
}

/// Pre-depth and pre-pattern images must attest the exact old verification
/// cost and pay for the newly required checks under both current ceilings.
#[test]
fn historical_work_is_checked_at_its_original_phase() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        for (version, declared) in [(2, 4), (3, 4), (4, 8), (10, 8)] {
            let mut builder = Budget::new(&policy);
            let image = if version < 4 {
                ready(host.assemble(&mut builder, &BLOCK, None)).unwrap()
            } else {
                ready(host.literals(&mut builder, u16::from(b'z'), 1)).unwrap()
            };
            assert!(image.verify_work() > declared);
            let mut saved = Budget::new(&policy);
            let (code, memory) = ready(image.duplicate(&host, &mut saved)).unwrap();
            memory.keep();
            let mut stream = Stream(vec![]);
            let mut out = Encoder::new(&host, &mut stream, &saved, 1).unwrap();
            code.write_snapshot(&mut out).unwrap();
            let checkpoint = out.finish().unwrap();
            let current = stream.0.clone();
            stream.0[1] = Atom::U32(version);
            let cost = stream.0.len() - image.byte_len() - 1;
            for wrong in [declared - 1, declared + 1] {
                stream.0[cost] = Atom::U64(u64::try_from(wrong).unwrap());
                let mut reader = Input(stream.0.iter());
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
                assert!(matches!(
                    ready(Program::read_snapshot(&host, &mut budget, &mut input)),
                    Err(SnapshotError::Fault(Fault::Bytecode(
                        BytecodeError::WorkMismatch
                    )))
                ));
                host.released(&budget);
            }
            stream.0[cost] = Atom::U64(u64::try_from(declared).unwrap());
            let path = CodeUpgrade::image(version).unwrap();
            // Both paths pay for the six scope scans. Version 2 also
            // checks whether the original declaration roles are known.
            let context = if version == 2 { 8 } else { 6 };
            let required = image.verify_work()
                + context * usize::try_from(image.layout().instructions).unwrap()
                + image
                    .layout()
                    .migration_work(image.sections(), path)
                    .unwrap();
            for (resource, total) in [
                (Resource::VerifyWork, required),
                (Resource::SnapshotWork, stream.0.len() + required),
            ] {
                for limit in [total - 1, total, total + 1] {
                    let mut ceiling = policy.clone();
                    ceiling.set(resource, Limit::Finite(limit));
                    let mut reader = Input(stream.0.iter());
                    let (mut input, mut budget) =
                        Decoder::new(&host, &mut reader, &checkpoint, &ceiling, 1).unwrap();
                    {
                        let result = ready(Program::read_snapshot(&host, &mut budget, &mut input));
                        if limit < total {
                            assert!(
                                matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
                            );
                        } else {
                            let (restored, memory) = result.unwrap();
                            input.finish().unwrap();
                            assert_eq!(memory.used(Resource::Fuel), saved.used(Resource::Fuel));
                            assert_eq!(restored.verify_work(), code.verify_work());
                            let mut again = Stream(vec![]);
                            let mut out = Encoder::new(&host, &mut again, &memory, 1).unwrap();
                            restored.write_snapshot(&mut out).unwrap();
                            out.finish().unwrap();
                            assert_eq!(again.0, current);
                        }
                    }
                    host.released(&budget);
                }
            }
        }
    }
}

/// Historical packed bytes reject malformed padding or newer instructions
/// at the original edge. Suspending and dropping added scope verification
/// releases storage and prevents reuse of its unsettled work allowance.
#[test]
fn abandoned_and_invalid_old_images_do_not_publish_code() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut original = Budget::new(&policy);
        let code = ready(host.assemble(&mut original, &BLOCK, None)).unwrap();
        let mut stream = Stream(vec![]);
        let mut out = Encoder::new(&host, &mut stream, &original, 1).unwrap();
        code.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let payload = stream.0.len() - code.byte_len();
        stream.0[1] = Atom::U32(2);
        stream.0[payload - 1] = Atom::U64(4);
        for (position, replacement, cause) in [
            (1, Atom::U32(1), CodeMigrationError::UnknownVersion),
            (1, Atom::U32(u32::MAX), CodeMigrationError::FutureVersion),
            (
                payload + 2,
                Atom::U8(1),
                CodeStep::References.malformed(CodeRecord::Instruction),
            ),
            (
                payload,
                Atom::U8(86),
                CodeStep::References.incompatible(CodeRecord::Instruction),
            ),
        ] {
            let previous = std::mem::replace(&mut stream.0[position], replacement);
            let mut reader = Input(stream.0.iter());
            let (mut input, mut budget) =
                Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
            let error = ready(Program::read_snapshot(&host, &mut budget, &mut input))
                .err()
                .unwrap();
            assert!(matches!(error, SnapshotError::CodeMigration(e) if e == cause));
            assert_eq!(
                std::error::Error::source(&error).unwrap().downcast_ref(),
                Some(&cause)
            );
            assert_eq!(error.to_string(), cause.to_string());
            host.released(&budget);
            stream.0[position] = previous;
        }
        let mut reader = Input(stream.0.iter());
        let (mut input, mut budget) =
            Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
        *host.mode.lock().unwrap() = Mode::Pause;
        {
            let task = pin!(Program::read_snapshot(&host, &mut budget, &mut input));
            assert!(
                task.poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert!(matches!(
            input.finish(),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        host.released(&budget);
        *host.mode.lock().unwrap() = Mode::Normal;
        let mut reader = Input(stream.0.iter());
        let (mut input, mut budget) =
            Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
        drop(ready(Program::read_snapshot(&host, &mut budget, &mut input)).unwrap());
        input.finish().unwrap();
        host.released(&budget);
    }
}
