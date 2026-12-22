//! Storage invariants for Wasm aggregates and raw bytes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use jillclimb_wasm_host::{Damage, Local, run, wat};
use willclimb::module::{Access, Immediate, Instruction, MemArg, opcode as op};
use willclimb::{EqRef, Error, I31, Limits, Policy, Reference, Store, Trap, Value, parse};
use willclimb_aggregate::{Context, Heap, ObjectLayout};
use willclimb_memory::{Modified, Pending, Writes};
use willclimb_stack::{Stack, StackExtent};
use willclimb_task::{Operands, RecordCell, Task};

/// Exercise host record faults without issuing an unchecked GC object.
#[derive(Debug, PartialEq)]
struct RawObject((usize, u32), willclimb::module::Span);

impl willclimb_task::RecordHeader for RawObject {
    type Metadata = (usize, u32);
    type Cell = RecordCell;

    fn from_parts(metadata: Self::Metadata, cells: willclimb::module::Span) -> Self {
        Self(metadata, cells)
    }
}

impl willclimb_task::MutableCells for RawObject {}

struct Stop(Local, AtomicUsize);
impl willclimb::Storage for Stop {
    type Buffer<T: Send + Sync> = <Local as willclimb::Storage>::Buffer<T>;

    fn buffer<T>(&self) -> Self::Buffer<T>
    where
        T: Send + Sync,
    {
        self.0.buffer()
    }

    fn cancelled(&self) -> bool {
        self.1.fetch_sub(1, SeqCst) == 0
    }
}
impl willclimb::Host for Stop {}

struct PeerStop<'a>(&'a AtomicBool);

impl willclimb_engine::MirrorPayer for PeerStop<'_> {
    fn stopped(&mut self) -> bool {
        self.0.swap(false, SeqCst)
    }
}

/// A stale operand depth cannot retire a live activation on a failed rewind.
#[test]
fn stale_operand_boundary() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty_return.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    let root = stack.boundary();
    run(stack.reserve(&mut task, 2, StackExtent::Operands)).unwrap();
    run(stack.values_mut().push(&mut task, Value::I32(9))).unwrap();
    let stale = stack.boundary();
    stack.values_mut().pop(&task).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let frame = stack.frame(&task).unwrap();
    assert_eq!(stack.rewind(&task, stale), Err(Error::Argument));
    assert!(stack.frame(&task).unwrap() == frame);
    // A transient short operand view also leaves both controls live.
    host.faults().short_once = Some(stack.values().capacity());
    assert_eq!(stack.rewind(&task, root), Err(Error::InvalidState));
    assert!(stack.frame(&task).unwrap() == frame);
    let peer = Task::new(&host, Policy::default());
    assert_eq!(stack.clear(&peer), Err(Error::InvalidState));
    assert!(stack.frame(&task).unwrap() == frame);
    assert_eq!(stack.rewind(&task, root), Ok(0));
}

/// A saved depth from another block cannot retire a retained frame's return label.
#[test]
fn stale_control_boundary() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/stale_control_boundary.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let outer = stack.boundary();
    run(stack.call(&mut task, 0, view, view.funcs[1])).unwrap();
    let stale = stack.boundary();
    stack.rewind(&task, outer).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[1])).unwrap();
    let current = stack.frame(&task).unwrap();
    assert_eq!(stack.rewind(&task, stale), Err(Error::InvalidState));
    assert!(stack.frame(&task).unwrap() == current);
    run(stack.values_mut().push(&mut task, Value::I32(9))).unwrap();
    assert_eq!(
        run(stack.replace_arguments(&mut task, stale, 0, 1)),
        Err(Error::InvalidState)
    );
    assert_eq!(stack.values().get(&task, 0).unwrap(), Value::I32(9));
    assert!(stack.frame(&task).unwrap() == current);
    stack.rewind(&task, outer).unwrap();
    stack.frame(&task).unwrap();
}

/// A rejected transfer preserves the block, results and selector for retry.
#[test]
fn table_branch_retries_after_rejected_controls() {
    for (targets, remaining) in [("0 1", 1), ("1 0", 0)] {
        let host = Local::default();
        let code = format!(
            include_str!("cases/table_branch_retries_after_rejected_controls.wat.in"),
            targets = targets
        );
        let module = parse(&host, &wat(&code), Limits::default()).unwrap();
        let view = *module.metadata().unwrap().view();
        let mut task = Task::new(&host, Policy::default());
        let mut stack = Stack::new(&host);
        run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
        run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
        let operands = [9, 17, 0];
        for value in operands {
            run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
            run(stack.values_mut().push(&mut task, Value::I32(value))).unwrap();
        }
        let frame = stack.frame(&task).unwrap();
        let live = task.live();
        for count in [stack.frame_count(), stack.label_count()] {
            host.faults().hide_last = Some(count);
            assert_eq!(
                run(stack.advance(&mut task, |_| Ok(&view))).err(),
                Some(Error::InvalidState)
            );
            // A complete writable view can still signal cancellation.
            host.faults().cancel_write = Some((count, std::sync::Arc::clone(&host.cancelled)));
            assert_eq!(
                run(stack.advance(&mut task, |_| Ok(&view))).err(),
                Some(Error::Cancelled)
            );
            assert!(
                host.cancelled
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
            );
            assert!(stack.frame(&task).unwrap() == frame);
            assert_eq!(stack.label_count(), 2);
            for (i, value) in operands.into_iter().enumerate() {
                assert_eq!(stack.values().get(&task, i).unwrap(), Value::I32(value));
            }
        }
        run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
        assert_eq!(stack.frame_count(), remaining);
        assert_eq!(stack.label_count(), remaining);
        assert_eq!(stack.values().count(), 1);
        assert_eq!(stack.values().get(&task, 0).unwrap(), Value::I32(17));
        assert_eq!(task.live(), live);
    }
}

/// A short operand view must not let an exception skip an activation on retry.
#[test]
fn short_unwind_view() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty_return.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.reserve(&mut task, 3, StackExtent::Operands)).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.values_mut().push(&mut task, Value::I32(9))).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let frame = stack.frame(&task).unwrap();
    let id = willclimb::ExceptionId(0);
    host.faults().short_once = Some(stack.values().capacity());
    assert_eq!(
        stack.pop_handler(&mut task, id).err(),
        Some(Error::InvalidState)
    );
    assert!(stack.frame(&task).unwrap() == frame);
    assert!(stack.pop_handler(&mut task, id).unwrap().is_none());
    assert_eq!(stack.frame_count(), 1);
    assert_eq!(stack.values().get(&task, 0).unwrap(), Value::I32(9));
}

/// A bad second control view cannot retire only half of a call.
#[test]
fn paired_retirement() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/stale_control_boundary.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    let parked = stack.boundary();
    run(stack.values_mut().push(&mut task, Value::I32(9))).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[1])).unwrap();
    let frame = stack.frame(&task).unwrap();
    assert_eq!(stack.frame_count(), 2);
    assert_eq!(stack.label_count(), 3);
    // A rejected callback retirement preserves arguments even when its
    // results require a new operand allocation.
    let before = task.live();
    for count in [1, stack.values().capacity() + 1] {
        host.faults().hide_last = Some(stack.label_count());
        assert_eq!(
            run(stack.replace_arguments(&mut task, parked, 0, count)),
            Err(Error::InvalidState)
        );
        assert_eq!(stack.values().count(), 1);
        assert_eq!(stack.values().get(&task, 0).unwrap(), Value::I32(9));
        assert!(stack.frame(&task).unwrap() == frame);
        assert_eq!(task.live(), before);
    }
    host.faults().hide_last = Some(stack.label_count());
    assert_eq!(stack.rewind(&task, parked), Err(Error::InvalidState));
    assert!(stack.frame(&task).unwrap() == frame);
    host.faults().hide_last = Some(stack.frame_count());
    let id = willclimb::ExceptionId(0);
    assert_eq!(
        stack.pop_handler(&mut task, id).err(),
        Some(Error::InvalidState)
    );
    assert!(stack.frame(&task).unwrap() == frame);
    host.faults().hide_last = Some(stack.frame_count());
    assert_eq!(stack.clear(&task), Err(Error::InvalidState));
    assert_eq!(stack.values().get(&task, 0).unwrap(), Value::I32(9));
    assert!(stack.frame(&task).unwrap() == frame);
    assert_eq!(stack.rewind(&task, parked), Ok(0));
    assert_eq!(stack.label_count(), 2);
    assert_eq!(stack.frame_count(), 1);
}

/// Array creation and in-place initialization from data preserve signaling
/// NaN payloads without converting the bytes through host floats.
#[test]
fn data_bits() {
    let source = wat(include_str!("cases/data_bits.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let read = store.entry(instance, "read").unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap().raw(),
        [Value::F32(0x7f80_0001), Value::F64(0xfff0_0000_0000_00fe)]
    );
}

/// A data segment can begin between aligned words. The last partial
/// word is out of bounds; an empty range may start exactly at the end.
#[test]
fn segment_edges() {
    let source = wat(include_str!("cases/segment_edges.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let read = store.entry(instance, "read").unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap().raw(),
        [Value::I32(0x1235)]
    );
    let len = store.entry(instance, "len").unwrap();
    for (start, count) in [(1, 2), (5, 0)] {
        assert_eq!(
            run(store.invoke(len, &[Value::I32(start), Value::I32(count)])),
            Err(Error::Trap(Trap::MemoryBounds))
        );
    }
    assert_eq!(
        run(store.invoke(len, &[Value::I32(4), Value::I32(0)]))
            .unwrap()
            .raw(),
        [Value::I32(0)]
    );
}

/// Invalid memory operands cannot turn a guest reference into raw bytes,
/// even if the invocation bypasses the validator.
#[test]
fn reference_storage() {
    let mem = MemArg {
        memory: 0,
        offset: 0,
    };
    let mut bytes = [1; 16];
    let mut modified = Modified::default();
    let mut values = [
        Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(0)))),
        Value::I32(0),
    ]
    .into_iter();
    assert_eq!(
        Pending::pop(Access::decode(op::I32_STORE, 0, None).unwrap(), mem, || {
            Ok(values.next().unwrap())
        })
        .and_then(|pending| {
            let Pending::Write(write) = pending else {
                panic!("expected a store")
            };
            write.execute(Writes::memory(&mut bytes, &mut modified))
        }),
        Err(Trap::InvalidState)
    );
    assert_eq!(
        Access::decode(op::NOP, 0, None),
        Err(willclimb::module::Error::Invalid)
    );
    assert_eq!(bytes, [1; 16]);
    assert!(modified.range().is_empty());
}

/// Raw data cannot initialize a reference array even when the count is zero
/// and dispatch bypasses module validation.
#[test]
fn reference_array_data() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/reference_array_data.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let mut heap = Heap::new(&host);
    for count in [0, 1] {
        run(stack.push(&mut task, Value::I32(0))).unwrap();
        run(stack.push(&mut task, Value::I32(count))).unwrap();
        let ins = Instruction {
            op: op::ARRAY_NEW_DATA,
            arg: Immediate::Pair(0, 0),
            next: 0,
        };
        let context = Context {
            owner: 0,
            view: *module.metadata().unwrap().view(),
            data: &[0; 16],
            elem: willclimb_task::ElementItems::default(),
        };
        assert_eq!(
            run(heap.execute(&mut task, &mut stack, ins, context)),
            Err(Error::InvalidState)
        );
        assert_eq!(heap.objects().count(), 0);
        assert_eq!(heap.cells(&task).unwrap().len(), 0);
    }
}

/// Reject malformed dispatch before publishing any new object.
#[test]
fn mismatched_composites() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/mismatched_composites.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let mut heap = Heap::new(&host);
    run(stack.push(&mut task, Value::Ref(Reference::Eq(EqRef::Struct(0))))).unwrap();
    for (op, arg) in [
        (op::STRUCT_NEW, Immediate::None),
        (op::STRUCT_NEW, Immediate::U32(0)),
        (op::ARRAY_NEW, Immediate::U32(1)),
        (op::STRUCT_NEW, Immediate::U32(2)),
        (op::ARRAY_LEN, Immediate::None),
    ] {
        let ins = Instruction { op, arg, next: 0 };
        let context = Context {
            owner: 0,
            view: *module.metadata().unwrap().view(),
            data: &[],
            elem: willclimb_task::ElementItems::default(),
        };
        assert_eq!(
            run(heap.execute(&mut task, &mut stack, ins, context)),
            Err(Error::InvalidState)
        );
    }
    assert_eq!(heap.objects().count(), 0);
    assert_eq!(heap.cells(&task).unwrap().len(), 0);
}

/// A control instruction with missing operands or the wrong metadata
/// cannot move data to an invalid frame base or leave a stray label.
#[test]
fn stack_boundaries() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/stack_boundaries.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.values_mut().push(&mut task, Value::I32(5))).unwrap();
    for (base, arity) in [(1, 1), (0, 2)] {
        assert_eq!(
            run(stack.keep(&mut task, base, arity)),
            Err(Error::InvalidState)
        );
        assert_eq!(stack.values().read_from(&task, 0).unwrap(), [Value::I32(5)]);
    }
    let mut view = *module.metadata().unwrap().view();
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    view.controls = &[];
    assert_eq!(
        run(stack.advance(&mut task, |_| Ok(&view))).err(),
        Some(Error::InvalidState)
    );
    assert_eq!(stack.label_count(), 1);
}

/// A control-only stack still owns its first operand reservation.
#[test]
fn first_operand_payer() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/first_operand_payer.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    for kind in [None, Some(StackExtent::Frames), Some(StackExtent::Labels)] {
        let mut task = Task::new(&host, Policy::default());
        let mut peer = Task::new(&host, Policy::default());
        let mut stack = Stack::new(&host);
        if let Some(kind) = kind {
            run(stack.reserve(&mut task, 1, kind)).unwrap();
        } else {
            run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
        }
        assert_eq!(stack.values().capacity(), 0);
        assert_eq!(
            run(stack.values_mut().push(&mut peer, Value::I32(1))),
            Err(Error::InvalidState)
        );
        assert_eq!((peer.live(), peer.spent()), (0, 0));
        assert_eq!(stack.values().count(), 0);
        run(stack.values_mut().push(&mut task, Value::I32(1))).unwrap();
        assert_eq!(stack.values_mut().pop(&task).unwrap(), Value::I32(1));
    }
}

/// A foreign task cannot fund an instruction or retire another task's controls.
#[test]
fn instruction_payer() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/first_operand_payer.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut peer = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.values_mut().push(&mut task, Value::I32(5))).unwrap();
    for kind in [StackExtent::Frames, StackExtent::Labels] {
        assert_eq!(
            run(stack.reserve(&mut peer, 1, kind)),
            Err(Error::InvalidState)
        );
    }
    assert_eq!(
        run(stack.call(&mut peer, 0, view, view.funcs[0])),
        Err(Error::InvalidState)
    );
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let pc = stack.frame(&task).unwrap().pc;
    assert_eq!(
        run(stack.advance(&mut peer, |_| Ok(&view))).err(),
        Some(Error::InvalidState)
    );
    assert_eq!(run(stack.tail(&mut peer, 0)), Err(Error::InvalidState));
    assert_eq!(run(stack.branch(&mut peer, 0)), Err(Error::InvalidState));
    assert_eq!((peer.live(), peer.spent()), (0, 0));
    assert_eq!(stack.frame(&task).unwrap().pc, pc);
    assert!(
        run(stack.advance(&mut task, |_| Ok(&view)))
            .unwrap()
            .is_some()
    );
    // The final end belongs to the original task just like the opener.
    assert_eq!(
        run(stack.advance(&mut peer, |_| Ok(&view))).err(),
        Some(Error::InvalidState)
    );
    assert!(
        run(stack.advance(&mut task, |_| Ok(&view)))
            .unwrap()
            .is_none()
    );
    assert_eq!(stack.frame_count(), 0);
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), [Value::I32(5)]);
}

/// Packed fields and widening loads extend the stored bits according to
/// the reader's signedness, not the sign of the original input.
#[test]
fn packed_extensions() {
    let source = wat(include_str!("cases/packed_extensions.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let read = store.entry(instance, "read").unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap().raw(),
        [-1, i32::from(u16::MAX), -128, 128].map(Value::I32)
    );
}

/// Making a larger shared prefix visible must refresh previously hidden writes.
#[test]
fn expanding_mirror() {
    let source = wat(include_str!("cases/expanding_mirror.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.memory_entry(instance, "a").unwrap();
    let mut local = [0; 2];
    store.memory_mut(a).unwrap()[1] = 7;
    let mut prefix = willclimb::Mirror::new(&mut local[..1]);
    store.sync_memory(a, &mut prefix).unwrap();
    assert_eq!(prefix.read(), [0]);
    let mut full = willclimb::Mirror::new(&mut local);
    store.sync_memory(a, &mut full).unwrap();
    assert_eq!(full.read(), [0, 7]);
}

/// Reopening a larger bridge view cannot reuse the shorter acknowledgment.
#[test]
fn expanding_bridge_mirror() {
    use climb_buffer_bytes::Bytes;
    use core::cell::Cell;

    struct Prefix<'a> {
        bytes: [[u8; 2]; 2],
        bank: &'a Cell<usize>,
        len: &'a Cell<usize>,
    }

    impl AsRef<[u8]> for Prefix<'_> {
        fn as_ref(&self) -> &[u8] {
            &self.bytes[self.bank.get()][..self.len.get()]
        }
    }

    impl AsMut<[u8]> for Prefix<'_> {
        fn as_mut(&mut self) -> &mut [u8] {
            &mut self.bytes[self.bank.get()][..self.len.get()]
        }
    }

    let source = wat(include_str!("cases/expanding_mirror.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.memory_entry(instance, "a").unwrap();
    let len = Cell::new(1);
    let bank = Cell::new(0);
    let data = Prefix {
        bytes: [[0; 2]; 2],
        bank: &bank,
        len: &len,
    };
    let mut local = Bytes::new((), Some(data));
    let usage = (store.spent(), store.live());
    for value in [7, 9] {
        store.memory_mut(a).unwrap()[1] = value;
        // Both loans can agree on a different bank even at the same length.
        for (index, visible) in [(0, 1), (0, 2), (1, 2)] {
            bank.set(index);
            len.set(visible);
            local
                .mirror(visible)
                .unwrap()
                .write(&store.memory(a).unwrap()[..visible])
                .unwrap();
            assert_eq!(local.read(visible).unwrap(), &[0, value][..visible]);
        }
    }
    assert_eq!((store.spent(), store.live()), usage);
}

/// Only successful destination writes reach the mirror, including overlapping
/// copies. Failed transfers retain the entire envelope for retry.
#[test]
fn memory_write_log() {
    let source = wat(include_str!("cases/memory_write_log.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.memory_entry(instance, "a").unwrap();
    let b = store.memory_entry(instance, "b").unwrap();
    let copy = store.entry(instance, "copy").unwrap();
    let writes = store.entry(instance, "writes").unwrap();
    let len = store.memory(a).unwrap().len();
    let mut left = vec![0; len];
    let mut right = vec![0; len];
    let mut ma = willclimb::Mirror::new(&mut left);
    let mut mb = willclimb::Mirror::new(&mut right);
    // Cancellation from a host borrow leaves the bytes, pairing and pending range untouched.
    let charge = (store.live(), store.spent());
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    let result = store.sync_memory(a, &mut ma);
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(result, Err(Error::Cancelled));
    assert!(ma.needs_read());
    assert_eq!(&ma.read()[5..8], &[0; 3]);
    assert_eq!((store.live(), store.spent()), charge);
    assert_eq!(store.sync_memory(a, &mut ma).unwrap(), 5..8);
    assert_eq!(&ma.read()[5..8], b"abc");
    assert!(!ma.needs_read());
    run(store.invoke(copy, &[])).unwrap();
    assert!(store.sync_memory(a, &mut ma).unwrap().is_empty());
    for wrong_len in [len - 1, len + 1] {
        let mut local = vec![0; wrong_len];
        let mut wrong = willclimb::Mirror::new(&mut local);
        assert_eq!(store.sync_memory(b, &mut wrong), Err(Error::InvalidState));
    }
    assert_eq!(store.sync_memory(b, &mut mb).unwrap(), 8..12);
    assert_eq!(&mb.read()[8..12], b"aabc");
    assert_eq!(
        run(store.invoke(writes, &[])),
        Err(Error::Trap(Trap::MemoryBounds))
    );
    assert_eq!(store.sync_memory(a, &mut ma).unwrap(), 3..9);
    assert_eq!(ma.read(), store.memory(a).unwrap());
    store.memory_mut(a).unwrap()[0] = 7;
    // The same failure cannot consume an incremental update.
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    let result = store.sync_memory(a, &mut ma);
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(result, Err(Error::Cancelled));
    assert!(!ma.needs_read());
    assert_eq!(ma.read()[0], 0);
    assert_eq!(store.sync_memory(a, &mut ma).unwrap(), 0..len);
    assert_eq!(ma.read()[0], 7);

    // An independent host can reuse b's clean destination and then
    // return to a's old mirror after the intervening log was consumed.
    store.sync_memory(a, &mut mb).unwrap();
    assert_eq!(mb.read(), store.memory(a).unwrap());
    store.memory_mut(a).unwrap()[0] = 9;
    store.sync_memory(a, &mut mb).unwrap();
    assert!(store.sync_memory(a, &mut ma).unwrap().is_empty());
    assert_eq!(ma.read()[0], 9);

    // Equal addresses across stores are distinct, even on returning
    // to the original store without any further Wasm writes.
    let mut other = Store::new(&host, Policy::default());
    let instance = run(other.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(other.sync_memory(a, &mut ma), Err(Error::Argument));
    assert_eq!(ma.read()[0], 9);
    let local = other.memory_entry(instance, "a").unwrap();
    other.sync_memory(local, &mut ma).unwrap();
    assert_eq!(ma.read()[0], 0);
    store.sync_memory(a, &mut ma).unwrap();
    assert_eq!(ma.read()[0], 9);
}

/// Even without validation, a narrow store requires the stack
/// width specified by the opcode. A mismatch leaves the write log empty.
#[test]
fn store_operand_width() {
    let mem = MemArg {
        memory: 0,
        offset: 0,
    };
    let mut bytes = [1];
    let mut modified = Modified::default();
    for (op, value) in [
        (op::I32_STORE8, Value::I64(2)),
        (op::I64_STORE8, Value::I32(2)),
        (op::I32_ATOMIC_STORE8, Value::I64(2)),
        (op::I64_ATOMIC_STORE8, Value::I32(2)),
    ] {
        let mut values = [value, Value::I32(0)].into_iter();
        assert_eq!(
            Pending::pop(Access::decode(op, 0, None).unwrap(), mem, || Ok(values
                .next()
                .unwrap()))
            .and_then(|pending| {
                let Pending::Write(write) = pending else {
                    panic!("expected a store")
                };
                write.execute(Writes::memory(&mut bytes, &mut modified))
            }),
            Err(Trap::InvalidState)
        );
        assert_eq!(bytes, [1]);
        assert!(modified.range().is_empty());
    }
}

/// Every memory lane immediate selects exactly the bytes that were validated.
#[test]
fn memory_lanes() {
    use willclimb::module::Error::Invalid;

    for (read, write, width) in [
        (op::V128_LOAD8_LANE, op::V128_STORE8_LANE, size_of::<u8>()),
        (
            op::V128_LOAD16_LANE,
            op::V128_STORE16_LANE,
            size_of::<u16>(),
        ),
        (
            op::V128_LOAD32_LANE,
            op::V128_STORE32_LANE,
            size_of::<u32>(),
        ),
        (
            op::V128_LOAD64_LANE,
            op::V128_STORE64_LANE,
            size_of::<u64>(),
        ),
    ] {
        let align = width.trailing_zeros();
        assert_eq!(Access::decode(read, align, None), Err(Invalid));
        assert_eq!(Access::decode(write, align + 1, Some(0)), Err(Invalid));
        for index in u8::MIN..=u8::MAX {
            let load = Access::decode(read, align, Some(index));
            let store = Access::decode(write, 0, Some(index));
            let mut vector = [0; size_of::<u128>()];
            let start = width * usize::from(index);
            if start >= vector.len() {
                assert_eq!(load, Err(Invalid));
                assert_eq!(store, Err(Invalid));
                continue;
            }
            let Access::LoadLane(lane) = load.unwrap() else {
                panic!()
            };
            assert_eq!(store, Ok(Access::StoreLane(lane)));
            let mut expected = vector;
            expected[start..start + width].fill(u8::MAX);
            lane.select(&mut vector).unwrap().fill(u8::MAX);
            assert_eq!(vector, expected);
        }
    }
    assert_eq!(Access::decode(op::V128_LOAD, 0, Some(0)), Err(Invalid));
    assert_eq!(Access::decode(op::I32_ATOMIC_LOAD, 0, None), Err(Invalid));
}

/// Invalid memory operands must never hide a malformed function body.
#[test]
fn memory_syntax_precedes_static_semantics() {
    const END: u8 = 0x0b;
    const RESERVED: u8 = 0xff;
    let host = Local::default();
    for program in [
        include_str!("cases/overaligned_load.wat"),
        include_str!("cases/invalid_load_lane.wat"),
        include_str!("cases/unaligned_notify.wat"),
    ] {
        let mut source = wat(program);
        assert_eq!(
            parse(&host, &source, Limits::default()).err(),
            Some(willclimb::module::Error::Invalid)
        );
        assert_eq!(source.pop(), Some(END));
        source.push(RESERVED);
        assert_eq!(
            parse(&host, &source, Limits::default()).err(),
            Some(willclimb::module::Error::Malformed)
        );
    }
}

/// Neither a malformed packed field nor a refused write strands cells.
#[test]
fn interrupted_struct() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/interrupted_struct.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let mut heap = Heap::new(&host);
    let ins = Instruction {
        op: op::STRUCT_NEW,
        arg: Immediate::U32(0),
        next: 0,
    };
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    run(stack.push(&mut task, Value::I32(1))).unwrap();
    run(stack.push(&mut task, Value::I64(2))).unwrap();
    assert_eq!(
        run(heap.execute(&mut task, &mut stack, ins, context())),
        Err(Error::InvalidState)
    );
    assert_eq!(heap.objects().count(), 0);
    assert_eq!(heap.cells(&task).unwrap().len(), 0);
    stack.set(&task, 1, Value::I32(-1)).unwrap();
    for successes in 0..=stack.count() {
        host.faults().refuse_after = Some(successes);
        assert_eq!(
            run(heap.execute(&mut task, &mut stack, ins, context())),
            Err(Error::Allocation)
        );
        assert_eq!(heap.objects().count(), 0);
        assert_eq!(heap.cells(&task).unwrap().len(), 0);
    }
    run(heap.execute(&mut task, &mut stack, ins, context())).unwrap();
    assert_eq!(heap.cells(&task).unwrap(), [Value::I32(1), Value::I32(255)]);
}

/// Equal-sized banks cannot share an acknowledgment. A local write
/// invalidates the pairing even if the guest's write log is empty.
#[test]
fn switching_banks() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/expanding_mirror.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.memory_entry(instance, "a").unwrap();
    store.memory_mut(a).unwrap()[0] = 7;
    let balance = (store.spent(), store.live());
    let mut banks = [[0]; 2];
    for bank in &mut banks {
        let mut target = willclimb::Mirror::new(bank);
        assert!(target.needs_read());
        store.sync_memory(a, &mut target).unwrap();
        assert_eq!(target.read(), [7]);
        assert!(!target.needs_read());
        target.write()[0] = 42;
        assert!(target.needs_read());
        assert!(store.sync_memory(a, &mut target).unwrap().is_empty());
        assert_eq!(target.read(), [7]);
    }
    assert_eq!(banks, [[7]; 2]);
    assert_eq!(balance, (store.spent(), store.live()));
}

/// A refused object header cannot let a new object reuse an old field range.
#[test]
fn rollback_preserves_object_fields() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/rollback_preserves_object_fields.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let mut heap = Heap::new(&host);
    let ins = Instruction {
        op: op::STRUCT_NEW,
        arg: Immediate::U32(0),
        next: 0,
    };
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    run(stack.push(&mut task, Value::I32(7))).unwrap();
    run(heap.execute(&mut task, &mut stack, ins, context())).unwrap();
    run(stack.push(&mut task, Value::I32(8))).unwrap();
    host.faults().refuse_after = Some(1);
    host.faults().next = Some(Damage::ExtraDrop);
    let refused = run(heap.execute(&mut task, &mut stack, ins, context()));
    assert!(host.faults().next.is_none());
    let retry = run(heap.execute(&mut task, &mut stack, ins, context()));
    assert_eq!(heap.objects().count(), 1);
    assert_eq!(refused, Err(Error::InvalidState));
    assert_eq!(retry, Err(Error::InvalidState));
}

fn array_module(host: &Local) -> willclimb::Module<Local> {
    parse(
        host,
        &wat(include_str!("cases/array_module.wat")),
        Limits::default(),
    )
    .unwrap()
}

fn array_layout(module: &willclimb::Module<Local>, len: usize) -> ObjectLayout<'_> {
    ObjectLayout::decode(0, *module.metadata().unwrap().view(), 0, len).unwrap()
}

/// A decoder cannot issue a wrong scalar even on the last read.
#[test]
fn saved_scalar_retry() {
    use willclimb_task::RecordExtent;

    let host = Local::default();
    for (ty, valid, invalid) in [
        ("i32", Value::I32(7), Value::F32(0)),
        (
            "(ref extern)",
            Value::Ref(Reference::Extern(7)),
            Value::Ref(Reference::Null),
        ),
    ] {
        let module = parse(
            &host,
            &wat(&format!(
                include_str!("cases/saved_scalar_retry.wat.in"),
                ty = ty
            )),
            Limits::default(),
        )
        .unwrap();
        let layout = array_layout(&module, 2);
        let mut task = Task::new(&host, Policy::default());
        let mut heap = Heap::new(&host);
        run(heap.reserve(&mut task, 1, RecordExtent::Rows)).unwrap();
        run(heap.reserve(&mut task, 2, RecordExtent::Cells)).unwrap();
        let balance = (task.spent(), task.live());
        let mut values = [valid, invalid].into_iter();
        assert_eq!(
            heap.append(&mut task, &layout, Error::Argument, |_, _| {
                Ok(values.next().unwrap())
            }),
            Err(Error::Argument)
        );
        assert_eq!(heap.objects().count(), 0);
        assert_eq!(heap.cells(&task).unwrap().len(), 0);
        assert_eq!(
            heap.append(&mut task, &layout, Error::Argument, |_, _| Ok(valid)),
            Ok(0)
        );
        assert_eq!(heap.cells(&task).unwrap(), [valid; 2]);
        assert_eq!(balance, (task.spent(), task.live()));
    }
}

/// Copying an issued field must cost one unit even if the host hides it.
#[test]
fn hidden_field_reservation() {
    use willclimb_task::RecordExtent;

    let host = Local::default();
    let module = array_module(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut heap = Heap::new(&host);
    for extent in [RecordExtent::Rows, RecordExtent::Cells] {
        run(heap.reserve(&mut task, 2, extent)).unwrap();
    }
    heap.append(
        &mut task,
        &array_layout(&module, 2),
        Error::InvalidState,
        |_, _| Ok::<_, Error>(Value::I32(7)),
    )
    .unwrap();
    let balance = (task.spent(), task.live());
    host.faults().shift_on_length = Some(2);
    let growth = run(heap.reserve(&mut task, 3, RecordExtent::Cells));
    host.faults().shift_on_length = None;
    assert_eq!(growth, Err(Error::InvalidState));
    assert_eq!(balance, (task.spent(), task.live()));
    run(heap.reserve(&mut task, 3, RecordExtent::Cells)).unwrap();
    assert_eq!(heap.cells(&task).unwrap(), [Value::I32(7); 2]);
    assert_eq!(task.spent(), balance.0 + 2);
    assert_eq!(task.live(), balance.1 + std::mem::size_of::<Value>());
}

/// Both ends of a field range need an owner. A moved predecessor
/// cannot grant an otherwise unmoved object access to earlier fields.
#[test]
fn moved_gc_headers_do_not_rebind_fields() {
    use willclimb_task::RecordExtent;

    let host = Local::default();
    let module = array_module(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut heap = Heap::new(&host);
    run(heap.reserve(&mut task, 4, RecordExtent::Rows)).unwrap();
    run(heap.reserve(&mut task, 6, RecordExtent::Cells)).unwrap();
    for (slot, len) in [3, 1, 1, 1].into_iter().enumerate() {
        if slot == 2 {
            host.faults().next = Some(Damage::SwapPrefix);
        }
        let id = heap
            .append(
                &mut task,
                &array_layout(&module, len),
                Error::InvalidState,
                |_, _| Ok::<_, Error>(Value::I32(0)),
            )
            .unwrap();
        assert_eq!(id, slot);
    }
    assert!(host.faults().next.is_none());
    for slot in 0..3 {
        assert_eq!(heap.objects().get(&task, slot), Err(Error::InvalidState));
    }
    let last = heap.objects().get(&task, 3).unwrap();
    assert_eq!((last.fields.start, last.fields.len), (5, 1));
}

/// A host grant for an exported memory cannot overwrite a private memory.
#[test]
fn private_memory() {
    let host = Local::default();
    let public = parse(
        &host,
        &wat(include_str!("cases/private_memory.wat")),
        Limits::default(),
    )
    .unwrap();
    let private = parse(
        &host,
        &wat(include_str!("cases/private_memory_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut first = Store::new(&host, Policy::default());
    let a = run(first.instantiate(&public, |_, _, _| None)).unwrap();
    let mut other = Store::new(&host, Policy::default());
    let b = run(other.instantiate(&private, |_, _, _| None)).unwrap();
    let m = first.memory_entry(a, "m").unwrap();
    assert_eq!(
        other.memory_entry(b, "m"),
        Err(willclimb::ExportError::Missing)
    );
    let resources = (other.spent(), other.live());
    assert_eq!(other.memory(m), Err(Error::Argument));
    assert_eq!(other.memory_mut(m), Err(Error::Argument));
    assert_eq!(run(other.memory_grow(m, 1)), Err(Error::Argument));
    assert_eq!((other.spent(), other.live()), resources);
    let peek = other.entry(b, "peek").unwrap();
    assert_eq!(run(other.invoke(peek, &[])).unwrap().raw(), [Value::I32(0)]);
}

/// Neither half of a GC record can be funded or published on another account.
#[test]
fn aggregate_reservations_keep_one_payer() {
    use willclimb_task::RecordExtent::{Cells, Rows};

    for (first, second) in [(Rows, Cells), (Cells, Rows)] {
        let host = Local::default();
        let module = array_module(&host);
        let mut owner = Task::new(&host, Policy::default());
        let mut other = Task::new(&host, Policy::default());
        let mut heap = Heap::new(&host);
        run(heap.reserve(&mut owner, 2, first)).unwrap();
        assert_eq!(
            run(heap.reserve(&mut other, 2, second)),
            Err(Error::InvalidState)
        );
        run(heap.reserve(&mut owner, 2, second)).unwrap();
        let mut read = false;
        assert_eq!(
            heap.append(
                &mut other,
                &array_layout(&module, 2),
                Error::InvalidState,
                |_, _| {
                    read = true;
                    Ok::<_, Error>(Value::I32(9))
                }
            ),
            Err(Error::InvalidState)
        );
        assert!(!read);
        assert_eq!((other.live(), other.spent()), (0, 0));
        heap.append(
            &mut owner,
            &array_layout(&module, 2),
            Error::InvalidState,
            |_, _| Ok::<_, Error>(Value::I32(7)),
        )
        .unwrap();
        assert_eq!(heap.cells(&owner).unwrap(), [Value::I32(7); 2]);
    }
}

/// A foreign operand's numeric struct index cannot select the receiving task's field.
#[test]
fn aggregate_dispatch_requires_matching_accounts() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/aggregate_dispatch_requires_matching_accounts.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let setup = || {
        let mut task = Task::new(&host, Policy::default());
        let mut stack = Operands::new(&host);
        let mut heap = Heap::new(&host);
        let ins = Instruction {
            op: op::STRUCT_NEW_DEFAULT,
            arg: Immediate::U32(0),
            next: 0,
        };
        run(heap.execute(&mut task, &mut stack, ins, context())).unwrap();
        run(stack.push(&mut task, Value::I32(9))).unwrap();
        (task, stack, heap)
    };
    let (mut owner, mut own_stack, mut heap) = setup();
    let (mut other, mut other_stack, other_heap) = setup();
    let ins = Instruction {
        op: op::STRUCT_SET,
        arg: Immediate::Pair(0, 0),
        next: 0,
    };
    for foreign in [false, true] {
        let task = if foreign { &mut other } else { &mut owner };
        let balance = (task.live(), task.spent());
        assert_eq!(
            run(heap.execute(task, &mut other_stack, ins, context())),
            Err(Error::InvalidState)
        );
        assert_eq!(balance, (task.live(), task.spent()));
        assert_eq!(other_stack.count(), 2);
        assert_eq!(heap.cells(&owner).unwrap(), [Value::I32(0)]);
    }
    // Cancellation before admission preserves both operands for retry.
    let balance = (owner.live(), owner.spent());
    host.cancelled
        .store(true, core::sync::atomic::Ordering::SeqCst);
    let stopped = run(heap.execute(&mut owner, &mut own_stack, ins, context()));
    host.cancelled
        .store(false, core::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        (
            stopped,
            own_stack.count(),
            heap.cells(&owner).unwrap().get(0)
        ),
        (Err(Error::Cancelled), 2, Some(Value::I32(0)))
    );
    assert_eq!(balance, (owner.live(), owner.spent()));
    run(heap.execute(&mut owner, &mut own_stack, ins, context())).unwrap();
    assert_eq!(heap.cells(&owner).unwrap(), [Value::I32(9)]);
    assert_eq!(other_heap.cells(&other).unwrap(), [Value::I32(0)]);
}

/// A host view can change on the next borrow. An overlapping array copy
/// must finish on its admitted view or reject it before the first write.
#[test]
fn copy_uses_one_view() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/copy_uses_one_view.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let mut heap = Heap::new(&host);
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let values = [0, 1, 2, 3, 4, 5, 6].map(Value::I32);
    for value in values {
        run(stack.push(&mut task, value)).unwrap();
    }
    let new = Instruction {
        op: op::ARRAY_NEW_FIXED,
        arg: Immediate::Pair(0, 7),
        next: 0,
    };
    run(heap.execute(&mut task, &mut stack, new, context())).unwrap();
    let array = stack.pop(&task).unwrap();
    for skip in [0, 2] {
        for value in [array, Value::I32(1), array, Value::I32(0), Value::I32(6)] {
            run(stack.push(&mut task, value)).unwrap();
        }
        let copy = Instruction {
            op: op::ARRAY_COPY,
            arg: Immediate::Pair(0, 0),
            next: 0,
        };
        let before = (task.spent(), task.live());
        host.faults().short_read = Some((values.len(), skip));
        let result = run(heap.execute(&mut task, &mut stack, copy, context()));
        host.faults().short_read = None;
        assert_eq!((task.spent(), task.live()), (before.0 + 6, before.1));
        if result.is_err() {
            assert_eq!(heap.cells(&task).unwrap(), values);
        }
        if skip == 0 {
            assert_eq!(result, Err(Error::InvalidState));
        } else {
            result.unwrap();
            assert_eq!(
                heap.cells(&task).unwrap(),
                [0, 0, 1, 2, 3, 4, 5].map(Value::I32)
            );
        }
    }
}

/// An in-bounds flat offset can still name a neighbor. An empty row
/// owns no writable cells, even when it shares that neighbor's start.
#[test]
fn record_write_bounds() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    for len in [2, 0, 3] {
        run(records.room_for_row(&mut task)).unwrap();
        run(records.room_for_cells(&mut task, len)).unwrap();
        task.record(
            &mut records,
            len,
            |_, i| Ok::<_, Error>(RecordCell::Mutable(Value::I32(i32::try_from(i).unwrap()))),
            (0, 0),
        )
        .unwrap();
    }
    let other = Task::new(&host, Policy::default());
    assert_eq!(
        records.rows().get(&other, 0).err(),
        Some(Error::InvalidState)
    );
    assert_eq!(records.cells(&other).err(), Some(Error::InvalidState));
    assert_eq!(records.cell(&other, 0), Err(Error::InvalidState));
    assert!(matches!(
        records.edit(&other, 0, 0..1),
        Err(Error::InvalidState)
    ));
    assert!(matches!(
        records.select(&other, 0),
        Err(Error::InvalidState)
    ));
    for (slot, offset) in [(0, 2), (1, 2), (2, 1)] {
        assert_eq!(
            records.select(&task, slot).unwrap().field(offset),
            Err(Error::InvalidState)
        );
    }
    assert_eq!(
        records.select(&task, 2).unwrap().field(4),
        Ok(Value::I32(2))
    );
    for (slot, span) in [(0, 1..3), (1, 2..3), (2, 1..2), (3, 0..0)] {
        assert!(matches!(
            records.edit(&task, slot, span),
            Err(Error::InvalidState)
        ));
    }
    records
        .edit(&task, 1, 2..2)
        .unwrap()
        .fill_with(|_| Err(Error::InvalidState))
        .unwrap();
    for (slot, src) in [
        (0, 0..1),
        (2, 4..6),
        (0, 1..3),
        (2, 1..3),
        (1, 2..4),
        (3, 0..2),
    ] {
        assert_eq!(
            records.edit(&task, 2, 2..4).unwrap().copy(slot, src),
            Err(Error::InvalidState)
        );
    }
    // A cancelled edit cannot run a reader that clears the host signal.
    let permit = records.edit(&task, 0, 0..1).unwrap();
    host.cancelled
        .store(true, core::sync::atomic::Ordering::SeqCst);
    let write = permit.fill_with(|_| {
        host.cancelled
            .store(false, core::sync::atomic::Ordering::SeqCst);
        Ok(Value::I32(9))
    });
    assert_eq!(write, Err(Error::Cancelled));
    assert!(
        host.cancelled
            .swap(false, core::sync::atomic::Ordering::SeqCst)
    );
    // A reader can cancel after the edit begins. Do not publish its value.
    let permit = records.edit(&task, 0, 0..1).unwrap();
    let write = permit.fill_with(|_| {
        host.cancelled
            .store(true, core::sync::atomic::Ordering::SeqCst);
        Ok(Value::I32(9))
    });
    assert_eq!(write, Err(Error::Cancelled));
    host.cancelled
        .store(false, core::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        records.cells(&task).unwrap(),
        [0, 1, 0, 1, 2].map(Value::I32)
    );
    records.edit(&task, 2, 2..4).unwrap().copy(2, 3..5).unwrap();
    records
        .edit(&task, 0, 1..2)
        .unwrap()
        .fill_with(|_| Ok(Value::I32(42)))
        .unwrap();
    assert_eq!(
        records.cells(&task).unwrap(),
        [0, 42, 1, 2, 2].map(Value::I32)
    );
}

/// A malformed UTF-16 suffix cannot change the prefix of a prepaid copy.
#[test]
fn packed_half_loans() {
    let host = Stop(Local::default(), AtomicUsize::new(usize::MAX));
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 3)).unwrap();
    task.record(
        &mut records,
        3,
        |_, i| {
            Ok::<_, Error>(match i {
                0 | 1 => RecordCell::Half(17),
                _ => RecordCell::Byte(23),
            })
        },
        (0, 0),
    )
    .unwrap();
    let row = records.select(&task, 0).unwrap();
    assert_eq!(
        row.halves(0..3).unwrap().collect::<Vec<_>>(),
        [Ok(17), Ok(17), Err(Error::InvalidState)]
    );
    // A borrowed source can be cancelled while its consumer awaits credit.
    {
        let mut read = records.select(&task, 0).unwrap().halves(0..2).unwrap();
        assert_eq!(read.next(), Some(Ok(17)));
        host.1.store(0, SeqCst);
        assert_eq!(read.next(), Some(Err(Error::Cancelled)));
        host.1.store(usize::MAX, SeqCst);
    }
    let units = [0xd800, 0xffff];
    host.0.faults().next = Some(Damage::SwapFirst);
    assert!(matches!(
        records.edit(&task, 0, 0..2),
        Err(Error::InvalidState)
    ));
    let row = records.select(&task, 0).unwrap();
    assert!(row.halves(0..2).unwrap().eq([Err(Error::InvalidState); 2]));
    host.0.faults().next = Some(Damage::SwapFirst);
    assert_eq!(
        records.edit(&task, 0, 0..3).unwrap().halves(&[1, 2, 3]),
        Err(Error::InvalidState)
    );
    assert_eq!(
        records.edit(&task, 0, 0..1).unwrap().halves(&units),
        Err(Error::InvalidState)
    );
    let write = records.edit(&task, 0, 0..2).unwrap();
    host.1.store(0, SeqCst);
    assert_eq!(write.halves(&units), Err(Error::Cancelled));
    host.1.store(usize::MAX, SeqCst);
    assert_eq!(records.cells(&task).unwrap(), [17, 17, 23].map(Value::I32));
    records
        .edit(&task, 0, 0..2)
        .unwrap()
        .halves(&units)
        .unwrap();
    assert_eq!(
        records.cells(&task).unwrap(),
        [0xd800, 0xffff, 23].map(Value::I32)
    );
}

/// Cancellation may be sampled on either side of an overlapping copy.
/// Retrying after a partial move would read back overwritten source cells.
#[test]
fn interrupted_record_copy() {
    for checks in 0..4 {
        let host = Stop(Local::default(), AtomicUsize::new(usize::MAX));
        let mut task = Task::new(&host, Policy::default());
        let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
        run(records.room_for_row(&mut task)).unwrap();
        run(records.room_for_cells(&mut task, 4)).unwrap();
        task.record(
            &mut records,
            4,
            |_, i| Ok::<_, Error>(RecordCell::Mutable(Value::I32(i32::try_from(i).unwrap()))),
            (0, 0),
        )
        .unwrap();
        let empty = records.edit(&task, 0, 4..4).unwrap();
        host.1.store(0, SeqCst);
        assert_eq!(empty.copy(0, 0..0), Err(Error::Cancelled));
        host.1.store(usize::MAX, SeqCst);
        let original = [0, 1, 2, 3].map(Value::I32);
        let permit = records.edit(&task, 0, 1..4).unwrap();
        host.1.store(checks, SeqCst);
        let result = permit.copy(0, 0..3);
        host.1.store(usize::MAX, SeqCst);
        if checks < 3 {
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(records.cells(&task).unwrap(), original);
            records.edit(&task, 0, 1..4).unwrap().copy(0, 0..3).unwrap();
        } else {
            result.unwrap();
        }
        assert_eq!(records.cells(&task).unwrap(), [0, 0, 1, 2].map(Value::I32));
    }
}

// Relocation must not let either a tail call or exception discard caller locals.
#[test]
fn displaced_caller() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/displaced_caller.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    for tail in [true, false] {
        let mut task = Task::new(&host, Policy::default());
        let mut stack = Stack::new(&host);
        for &func in view.funcs {
            run(stack.call(&mut task, 0, view, func)).unwrap();
        }
        let capacity = stack.capacity(StackExtent::Frames) + 1;
        host.faults().next = Some(Damage::SwapPair);
        run(stack.reserve(&mut task, capacity, StackExtent::Frames)).unwrap();
        assert!(host.faults().next.is_none());
        let outcome = if tail {
            run(stack.tail(&mut task, 0))
        } else {
            stack
                .pop_handler(&mut task, willclimb::ExceptionId(0))
                .map(|_| ())
        };
        assert_eq!(stack.values().count(), 1);
        assert_eq!(stack.frame_count(), 2);
        assert_eq!(stack.label_count(), 2);
        assert_eq!(outcome, Err(Error::InvalidState));
    }
}

// No later decoder may run or clear cancellation. The suffix stays reusable.
#[test]
fn cancel_record_publication() {
    const WIDTH: usize = 3;
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    for row in 0..2 {
        let start = row * WIDTH;
        run(records.room_for_row(&mut task)).unwrap();
        run(records.room_for_cells(&mut task, WIDTH)).unwrap();
        let before = (task.live(), task.spent());
        for stop in 0..WIDTH {
            let mut reads = 0;
            let result = task.record(
                &mut records,
                WIDTH,
                |_, i| {
                    reads += 1;
                    host.cancelled
                        .store(i == stop, core::sync::atomic::Ordering::SeqCst);
                    Ok::<_, Error>(RecordCell::Mutable(Value::I32(7)))
                },
                (0, 0),
            );
            host.cancelled
                .store(false, core::sync::atomic::Ordering::SeqCst);
            assert_eq!(result.map(|(i, _)| i), Err(Error::Cancelled));
            assert_eq!(reads, stop + 1);
            assert_eq!(records.rows().count(), row);
            assert_eq!(records.cells(&task).unwrap().len(), start);
            assert_eq!(before, (task.live(), task.spent()));
        }
        task.record(
            &mut records,
            WIDTH,
            |_, i| {
                Ok::<_, Error>(RecordCell::Mutable(Value::I32(
                    i32::try_from(start + i).unwrap(),
                )))
            },
            (0, 0),
        )
        .unwrap();
        assert_eq!(before, (task.live(), task.spent()));
    }
    assert_eq!(
        records.cells(&task).unwrap(),
        [0, 1, 2, 3, 4, 5].map(Value::I32)
    );
}

// Decoder teardown can set cancellation on an empty record or clear a final reader signal.
#[test]
fn cancel_when_decoder_drops() {
    use core::sync::atomic::Ordering;

    struct Cancel<'a>(&'a Local, bool);
    impl Drop for Cancel<'_> {
        fn drop(&mut self) {
            self.0.cancelled.store(self.1, Ordering::SeqCst);
        }
    }

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    for len in [2, 0] {
        run(records.room_for_row(&mut task)).unwrap();
        run(records.room_for_cells(&mut task, len)).unwrap();
        let before = (task.live(), task.spent());
        let count = records.rows().count();
        for on_drop in [true, false] {
            if len == 0 && !on_drop {
                continue;
            }
            let cancel = Cancel(&host, on_drop);
            let read = move |_: &Task<'_, Local>, i| {
                let guard = &cancel;
                if !on_drop && i == 1 {
                    guard.0.cancelled.store(true, Ordering::SeqCst);
                }
                Ok::<_, Error>(RecordCell::Mutable(Value::I32(i32::try_from(i).unwrap())))
            };
            let result = task.record(&mut records, len, read, (0, 0));
            assert_eq!(host.cancelled.swap(false, Ordering::SeqCst), on_drop);
            assert_eq!(result.map(|(i, _)| i), Err(Error::Cancelled));
            assert_eq!(records.rows().count(), count);
        }
        task.record(
            &mut records,
            len,
            |_, i| Ok::<_, Error>(RecordCell::Mutable(Value::I32(i32::try_from(i).unwrap()))),
            (0, 0),
        )
        .unwrap();
        assert_eq!(records.cells(&task).unwrap(), [0, 1].map(Value::I32));
        assert_eq!(before, (task.live(), task.spent()));
    }
    // Reader teardown cannot publish the last edit, even when it clears a stop.
    let before = (task.live(), task.spent());
    for (range, on_drop) in [(0..1, true), (0..1, false), (0..0, true), (0..2, true)] {
        let cancel = Cancel(&host, on_drop);
        let result = records
            .edit(&task, 0, range.clone())
            .unwrap()
            .fill_with(move |_| {
                let guard = &cancel;
                if !on_drop {
                    guard.0.cancelled.store(true, Ordering::SeqCst);
                }
                Ok(Value::I32(42))
            });
        assert_eq!(host.cancelled.swap(false, Ordering::SeqCst), on_drop);
        assert_eq!(result, Err(Error::Cancelled));
        let first = if range.len() == 2 { 42 } else { 0 };
        assert_eq!(records.cells(&task).unwrap(), [first, 1].map(Value::I32));
        records
            .edit(&task, 0, range)
            .unwrap()
            .fill_with(|i| Ok(Value::I32(i32::try_from(i).unwrap())))
            .unwrap();
        assert_eq!(records.cells(&task).unwrap(), [0, 1].map(Value::I32));
        assert_eq!(before, (task.live(), task.spent()));
    }
}

/// A stop from the record header prevents the next writable host loan.
#[test]
fn stopped_record_loan() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 2)).unwrap();
    let ints = [7, 9];
    let values = ints.map(Value::I32);
    task.record(
        &mut records,
        2,
        |_, i| Ok::<_, Error>(RecordCell::Mutable(Value::I32(ints[i]))),
        (0, 0),
    )
    .unwrap();
    let before = (task.live(), task.spent());
    // Either the header or the cells may stop the next mutable loan.
    for extent in [1, 2] {
        host.faults().cancel_read = Some((extent, 0, std::sync::Arc::clone(&host.cancelled)));
        host.faults().next = Some(Damage::SwapFirst);
        let stopped = records.edit(&task, 0, 0..1).err();
        host.cancelled.store(false, SeqCst);
        assert_eq!(records.cells(&task).unwrap(), values);
        assert_eq!(stopped, Some(Error::Cancelled));
        assert_eq!(host.faults().next.take(), Some(Damage::SwapFirst));
    }

    // A short shared view cannot authorize a subsequent mutable borrow.
    host.faults().short_once = Some(2);
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(
        records.edit(&task, 0, 0..1).err(),
        Some(Error::InvalidState)
    );
    assert_eq!(host.faults().next.take(), Some(Damage::SwapFirst));
    assert_eq!(records.cells(&task).unwrap(), values);

    // A stop from the writable view itself cannot issue an edit permit.
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    let permit = records.edit(&task, 0, 0..1);
    host.cancelled.store(false, SeqCst);
    assert_eq!(permit.and_then(|p| p.copy(0, 1..2)), Err(Error::Cancelled));
    assert_eq!(records.cells(&task).unwrap(), values);
    records.edit(&task, 0, 0..1).unwrap().copy(0, 1..2).unwrap();
    assert_eq!(records.cells(&task).unwrap(), [values[1]; 2]);
    assert_eq!(before, (task.live(), task.spent()));
}

// A writable view cannot exchange its destination with another field.
#[test]
fn displaced_record_edit() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 2)).unwrap();
    let values = [Value::V128([99; 16]), Value::I32(8)];
    task.record(
        &mut records,
        2,
        |_, i| Ok::<_, Error>(RecordCell::Mutable(values[i].map_ref(|_| unreachable!()))),
        (0, 0),
    )
    .unwrap();
    let before = (task.live(), task.spent());
    host.faults().next = Some(Damage::SwapFirst);
    assert!(matches!(
        records.edit(&task, 0, 0..1),
        Err(Error::InvalidState)
    ));
    assert_eq!(records.cell(&task, 1), Err(Error::InvalidState));
    assert_eq!(records.cells(&task), Err(Error::InvalidState));
    host.faults().next = Some(Damage::SwapFirst);
    records.edit(&task, 0, 0..1).unwrap().copy(0, 0..1).unwrap();
    assert_eq!(records.cells(&task).unwrap(), values);
    assert_eq!(before, (task.live(), task.spent()));
}

// Failure partway through an append must rescue any live field that
// moved into the partial suffix before returning those slots to storage.
#[test]
fn displaced_record_rollback() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 1)).unwrap();
    task.record(
        &mut records,
        1,
        |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(7))),
        (0, 0),
    )
    .unwrap();
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 3)).unwrap();
    let before = (task.live(), task.spent());
    host.faults().next = Some(Damage::SwapPrefix);
    host.faults().skip_after = Some(2);
    let failed = task.record(
        &mut records,
        3,
        |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(99))),
        (0, 0),
    );
    assert_eq!(failed, Err(Error::InvalidState));
    assert!(host.faults().next.is_none());
    assert_eq!(records.rows().count(), 1);
    assert_eq!(records.cells(&task).unwrap(), [Value::I32(7)]);
    task.record(
        &mut records,
        3,
        |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(21))),
        (0, 0),
    )
    .unwrap();
    assert_eq!(
        records.cells(&task).unwrap(),
        [7, 21, 21, 21].map(Value::I32)
    );
    assert_eq!(before, (task.live(), task.spent()));
}

// A failed append can move a chain of live fields through one vacancy.
// Rollback must restore both values and their original write permissions.
#[test]
fn rotated_record_rollback() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 2)).unwrap();
    let cells = [
        RecordCell::Immutable(Value::I32(7)),
        RecordCell::Mutable(Value::I32(8)),
    ];
    task.record(&mut records, 2, |_, i| Ok::<_, Error>(cells[i]), (0, 0))
        .unwrap();
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 2)).unwrap();
    let before = (task.live(), task.spent());
    host.faults().next = Some(Damage::RotateAppend);
    host.faults().skip_after = Some(1);
    let failed = task.record(&mut records, 2, |_, i| Ok::<_, Error>(cells[i]), (0, 0));
    assert_eq!(failed, Err(Error::InvalidState));
    assert!(host.faults().next.is_none());
    assert_eq!(records.rows().count(), 1);
    assert_eq!(records.cells(&task).unwrap(), [7, 8].map(Value::I32));
    assert!(records.edit(&task, 0, 0..1).is_err());
    records.edit(&task, 0, 1..2).unwrap();
    task.record(&mut records, 2, |_, i| Ok::<_, Error>(cells[i]), (0, 0))
        .unwrap();
    assert_eq!(records.cells(&task).unwrap(), [7, 8, 7, 8].map(Value::I32));
    assert_eq!(before, (task.live(), task.spent()));
}

// A cancelled header publication restores every displaced identity.
#[test]
fn rotated_header_retry() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    let mut prior = Vec::new();
    for tag in [7, 8] {
        run(records.room_for_row(&mut task)).unwrap();
        let row = task
            .record(&mut records, 0, |_, _| Err(Error::Argument), (0, tag))
            .unwrap();
        prior.push(row);
    }
    run(records.room_for_row(&mut task)).unwrap();
    let before = (task.live(), task.spent());
    host.faults().next = Some(Damage::RotateAppend);
    host.faults().cancel_write = Some((3, std::sync::Arc::clone(&host.cancelled)));
    let failed = task.record(&mut records, 0, |_, _| Err(Error::Argument), (0, 9));
    assert_eq!(failed, Err(Error::Cancelled));
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(records.rows().count(), prior.len());
    for (id, issued) in prior {
        assert_eq!(records.rows().get(&task, id).unwrap(), issued);
    }
    let (id, issued) = task
        .record(&mut records, 0, |_, _| Err(Error::Argument), (0, 10))
        .unwrap();
    assert_eq!(records.rows().get(&task, id).unwrap(), issued);
    assert_eq!(before, (task.live(), task.spent()));
}

// A host retaining a refused header cannot issue its old type on retry.
#[test]
fn refused_header_retry() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    let before = (task.live(), task.spent());
    host.faults().next = Some(Damage::HideAppend);
    let failed = task.record(&mut records, 0, |_, _| Err(Error::Argument), (0, 1));
    assert_eq!(failed, Err(Error::InvalidState));
    assert_eq!(records.rows().count(), 0);
    let (id, issued) = task
        .record(&mut records, 0, |_, _| Err(Error::Argument), (0, 2))
        .unwrap();
    assert_eq!(records.rows().get(&task, id).unwrap(), issued);
    assert_eq!(before, (task.live(), task.spent()));
}

/// Rescue a displaced header on cancellation during append or writable borrow.
#[test]
fn cancelled_header_retry() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    let first = task
        .record(&mut records, 0, |_, _| Err(Error::Argument), (0, 7))
        .unwrap();
    run(records.room_for_row(&mut task)).unwrap();
    let before = (task.live(), task.spent());
    for during_append in [true, false] {
        host.faults().next = Some(Damage::ReversePair);
        let signal = std::sync::Arc::clone(&host.cancelled);
        if during_append {
            host.faults().cancel_append = Some((0, jillclimb_wasm_host::AppendStop::Write, signal));
        } else {
            host.faults().cancel_write = Some((2, signal));
        }
        let failed = task.record(&mut records, 0, |_, _| Err(Error::Argument), (0, 8));
        assert_eq!(failed, Err(Error::Cancelled));
        assert!(
            host.cancelled
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        );
        assert_eq!(records.rows().count(), 1);
        assert_eq!(records.rows().get(&task, first.0).unwrap(), first.1);
    }
    let (id, issued) = task
        .record(&mut records, 0, |_, _| Err(Error::Argument), (0, 9))
        .unwrap();
    assert_eq!(records.rows().get(&task, id).unwrap(), issued);
    assert_eq!(before, (task.live(), task.spent()));
}

/// Cancellation while appending a field or its header discards the
/// entire staged suffix. Retry can publish at the same position.
#[test]
fn stopped_record_append() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    for width in [2, 0, 1] {
        run(records.room_for_row(&mut task)).unwrap();
        run(records.room_for_cells(&mut task, width)).unwrap();
        let start = records.cells(&task).unwrap().len();
        let id = records.rows().count();
        let before = (task.spent(), task.live());
        for skip in 0..=width {
            for stop in [AppendStop::Vacancy, AppendStop::Write] {
                host.faults().cancel_append = Some((skip, stop, Arc::clone(&host.cancelled)));
                let result = task.record(
                    &mut records,
                    width,
                    |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(7))),
                    (0, 0),
                );
                assert!(host.cancelled.swap(false, SeqCst));
                assert_eq!(result.map(|(n, _)| n), Err(Error::Cancelled));
                assert_eq!(records.rows().count(), id);
                assert_eq!(records.cells(&task).unwrap().len(), start);
                assert_eq!(before, (task.spent(), task.live()));
            }
        }
        let (published, _) = task
            .record(
                &mut records,
                width,
                |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(12))),
                (0, 0),
            )
            .unwrap();
        assert_eq!(published, id);
    }
    assert_eq!(records.cells(&task).unwrap(), [Value::I32(12); 3]);
}

/// Publishing a second tag must not clear a stop and let start mutate state.
#[test]
fn stopped_tag_publication() {
    use std::sync::Arc;

    const BINDINGS: usize = 5;
    let host = Local::default();
    let source = wat(include_str!("cases/tag_publication.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    // Stop every binding read through the two exports and the start function.
    for skip in 0.. {
        let mut store = Store::new(&host, Policy::default());
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((BINDINGS, skip, Arc::clone(&host.cancelled)));
        let result = run(store.instantiate(&module, |_, _, _| None));
        let stopped = host.faults().cancel_read.take().is_none();
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        if !stopped {
            assert!(skip > 0);
            let global = store.global_entry(result.unwrap(), "g").unwrap();
            assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
            break;
        }
        assert_eq!(result.err(), Some(Error::Cancelled));
    }
}

/// A stopped bulk, load or GC operand cannot supply a later global write.
#[test]
fn stopped_installed_reads() {
    let source = wat(include_str!("cases/bulk_initialization.wat"));
    // One installed module and a local beneath three bulk operands.
    check_stopped_reads(&source, [1, 4]);
}

/// A stop during catch selection must not deliver its payload to a global write.
#[test]
fn stopped_exception_reads() {
    let source = wat(include_str!("cases/caught_payload.wat"));
    // One exception header and three active control labels.
    check_stopped_reads(&source, [1, 3]);
}

fn check_stopped_reads(source: &[u8], extents: [usize; 2]) {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(&host, source, Limits::default()).unwrap();
    for extent in extents {
        for skip in 0.. {
            let mut store = Store::new(&host, Policy::default());
            let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
            let entry = store.entry(instance, "run").unwrap();
            let global = store.global_entry(instance, "g").unwrap();
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
            host.faults().cancel_read = Some((extent, skip, Arc::clone(&host.cancelled)));
            let result = run(store.invoke(entry, &[])).err();
            let stopped = host.faults().cancel_read.take().is_none();
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            if !stopped {
                assert!(skip > 0);
                assert_eq!(result, None);
                assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
                break;
            }
            assert_eq!(result, Some(Error::Cancelled));
        }
    }
}

/// A rejected wrapper must observe a stop during cleanup before returning Argument.
#[test]
fn rejected_global_wrapper() {
    use willclimb::{EqRef, HostValue, I31, WrappedId};
    use willclimb_engine::{BridgeValue, bridge_global_set, bridge_unwrap};

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_global_assignment.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    for cancel in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let g = store.global_entry(instance, "g").unwrap();
        if cancel {
            host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
            host.faults().cancel_truncate = Some((0, std::sync::Arc::clone(&host.cancelled)));
        }
        let input = BridgeValue::Wrap(EqRef::I31(I31::from_i32(17)));
        let error = if cancel {
            Error::Cancelled
        } else {
            Error::Argument
        };
        assert_eq!(run(bridge_global_set(&mut store, g, input)), Err(error));
        assert!(host.faults().cancel_truncate.is_none());
        host.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        host.faults().resume_read = None;
        assert_eq!(
            bridge_unwrap(&store, WrappedId(0)),
            Err(Error::InvalidState)
        );
        assert_eq!(store.global(g), Ok(HostValue::I32(1)));
        run(store.global_set(g, HostValue::I32(23))).unwrap();
        assert_eq!(store.global(g), Ok(HostValue::I32(23)));
    }
}

/// A later operand read must not clear a stop on the address of global.set.
#[test]
fn stopped_global_assignment() {
    const BINDINGS: usize = 5;
    let host = Local::default();
    let source = wat(include_str!("cases/stopped_global_assignment.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    // Check each address loan, including entry selection and the destination.
    for skip in 0.. {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let set = store.entry(instance, "set").unwrap();
        let global = store.global_entry(instance, "g").unwrap();
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((BINDINGS, skip, std::sync::Arc::clone(&host.cancelled)));
        let result = run(store.invoke(set, &[])).err();
        let stopped = host.faults().cancel_read.take().is_none();
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        if !stopped {
            assert!(skip > 0);
            assert_eq!(result, None);
            assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
            break;
        }
        assert_eq!(result, Some(Error::Cancelled));
    }
}

/// Lending the activation cannot commit a cancelled or foreign jump.
#[test]
fn stopped_instruction_cursor() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/first_operand_payer.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut peer = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let before = stack.frame(&task).unwrap();
    let spent = task.spent();
    assert_eq!(
        stack.jump(&mut peer, before.pc.get() + 1),
        Err(Error::InvalidState)
    );
    assert!(stack.frame(&task).unwrap() == before);
    // A second read could clear a stop from the frame or its return label.
    let live = task.live();
    for skip in [0, 1] {
        let stop = std::sync::Arc::clone(&host.cancelled);
        host.faults().resume_read = Some(std::sync::Arc::clone(&stop));
        host.faults().cancel_read = Some((1, skip, stop));
        assert_eq!(stack.frame(&peer).err(), Some(Error::InvalidState));
        assert_eq!(
            run(stack.advance(&mut task, |_| Ok(&view))).err(),
            Some(Error::Cancelled)
        );
        assert!(host.cancelled.swap(false, SeqCst));
        host.faults().resume_read = None;
        assert_eq!((task.spent(), task.live()), (spent, live));
        assert!(stack.frame(&task).unwrap() == before);
    }
    // Cancelling as the host lends the frame keeps the paid work and old pc.
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(
        run(stack.advance(&mut task, |_| Ok(&view))).err(),
        Some(Error::Cancelled)
    );
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert!(stack.frame(&task).unwrap() == before);
    assert_eq!(task.spent(), spent + 1);
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    assert_eq!(task.spent(), spent + 2);
    assert_ne!(stack.frame(&task).unwrap().pc, before.pc);
}

/// A mutable label loan cannot hide a stop in the extent check before it.
#[test]
fn stopped_label_cut_preserves_return() {
    use std::sync::Arc;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty_return.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let before = (task.spent(), task.live());
    // The frame, its return label and the branch target were read first.
    host.faults().resume_write = Some(Arc::clone(&host.cancelled));
    host.faults().cancel_read = Some((1, 3, Arc::clone(&host.cancelled)));
    assert_eq!(run(stack.branch(&mut task, 0)), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    host.faults().resume_write = None;
    assert_eq!((stack.frame_count(), stack.label_count()), (1, 1));
    assert_eq!((task.spent(), task.live()), before);
    run(stack.branch(&mut task, 0)).unwrap();
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
}

/// A stop on a retired frame still completes the return and paired label cut.
#[test]
fn stopped_return_finishes_move() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/scalar_return.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    // Each frame and label cut can stop the payer during truncation or readback.
    for (skip, trim) in [(0, false), (1, false), (0, true), (1, true)] {
        let mut task = Task::new(&host, Policy::default());
        let mut stack = Stack::new(&host);
        run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
        for value in [7, 42] {
            run(stack.values_mut().push(&mut task, Value::I32(value))).unwrap();
        }
        let before = (task.spent(), task.live());
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        if trim {
            host.faults().cancel_truncate = Some((skip, Arc::clone(&host.cancelled)));
        } else {
            host.faults().cancel_read = Some((0, skip, Arc::clone(&host.cancelled)));
        }
        assert_eq!(run(stack.branch(&mut task, 0)), Err(Error::Cancelled));
        assert!(host.faults().cancel_read.is_none());
        assert!(host.faults().cancel_truncate.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
        assert_eq!(
            stack.values().read_from(&task, 0).unwrap(),
            [Value::I32(42)]
        );
        assert_eq!((task.spent(), task.live()), (before.0 + 1, before.1));
    }
}

/// An unwind cannot substitute its payer or install a catch after cancellation.
#[test]
fn catch_payer() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};
    use willclimb::ExceptionId;
    use willclimb_stack::Handler;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/catch_payer.raw.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut peer = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    let id = ExceptionId(0);
    assert_eq!(
        stack.pop_handler(&mut peer, id).err(),
        Some(Error::InvalidState)
    );
    assert_eq!(stack.label_count(), 2);
    let Some(Handler::Legacy { mut caught, .. }) = stack.pop_handler(&mut task, id).unwrap() else {
        panic!("expected a legacy handler");
    };
    run(caught.charge_arm()).unwrap();
    host.faults().cancel_append = Some((0, AppendStop::Vacancy, Arc::clone(&host.cancelled)));
    assert_eq!(caught.enter(), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(stack.label_count(), 1);
    stack.clear(&task).unwrap();
}

/// Batched empty blocks must honor a stop even when entering a prepaid label.
#[test]
fn prepaid_block_stop() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/prepaid_block_stop.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.reserve(&mut task, 3, StackExtent::Labels)).unwrap();
    for stop in [AppendStop::Vacancy, AppendStop::Write] {
        run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
        let before = (task.spent(), task.live());
        let start = stack.frame(&task).unwrap().pc.get();
        host.faults().cancel_append = Some((1, stop, Arc::clone(&host.cancelled)));
        let result = run(stack.advance(&mut task, |_| Ok(&view))).err();
        assert_eq!(result, Some(Error::Cancelled));
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(stack.label_count(), 2);
        // The cursor advanced past only the first two-byte opener.
        assert_eq!(stack.frame(&task).unwrap().pc.get(), start + 2);
        assert_eq!((task.spent(), task.live()), (before.0 + 2, before.1));
        stack.clear(&task).unwrap();
    }
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    assert_eq!(stack.label_count(), 3);
}

/// Prepaid blocks cannot swallow cancellation and return a guest result.
#[test]
fn guest_stops_at_prepaid_label() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};

    // The return label and activation precede both block labels.
    const ENTRY_ROWS: usize = 2;
    let host = Local::default();
    let source = wat(include_str!("cases/guest_stops_at_prepaid_label.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    for block in 0..2 {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let entry = store.entry(instance, "run").unwrap();
        assert_eq!(
            run(store.invoke(entry, &[])).unwrap().raw(),
            [Value::I32(42)]
        );
        let before = (store.spent(), store.live());
        host.faults().cancel_append = Some((
            ENTRY_ROWS + block,
            AppendStop::Vacancy,
            Arc::clone(&host.cancelled),
        ));
        assert_eq!(run(store.invoke(entry, &[])).err(), Some(Error::Cancelled));
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(store.spent() - before.0, 2 + block);
        assert_eq!(store.live(), before.1);
        // An interrupted execution remains terminal even after clearing the host flag.
        assert_eq!(
            run(store.invoke(entry, &[])).err(),
            Some(Error::InvalidState)
        );
    }
}

/// Unbound copies only borrow readable memory and leave the native write log intact.
#[test]
fn alternating_bridge_and_public_mirrors() {
    use climb_buffer_bytes::Bytes;
    use willclimb::Mirror;

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/alternating_bridge_and_public_mirrors.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.memory_entry(i, "a").unwrap();
    let b = store.memory_entry(i, "b").unwrap();
    let len = store.memory(a).unwrap().len();
    let mut first = Bytes::new((), Some(vec![0; len]));
    let mut second = Bytes::new((), Some(vec![0; len]));
    let mut target = vec![0; len];
    let mut public = Mirror::new(&mut target);
    let usage = (store.spent(), store.live());
    let copy = |store: &Store<'_, Local>, memory, bytes: &mut Bytes<_, _>| {
        bytes
            .mirror(len)
            .unwrap()
            .write(store.memory(memory).unwrap())
            .unwrap();
    };
    // Switching unbound destinations must preserve earlier writes.
    copy(&store, a, &mut first);
    store.memory_mut(a).unwrap()[0] = b'X';
    copy(&store, a, &mut second);
    copy(&store, a, &mut first);
    assert_eq!(first.read(len).unwrap()[0], b'X');
    // A previously clean destination also needs a full copy on changing sources.
    copy(&store, b, &mut second);
    assert_eq!(second.read(len).unwrap()[0], 0);
    for (memory, private, value) in [(a, &mut first, b'A'), (b, &mut second, b'B')] {
        copy(&store, memory, private);
        store.memory_mut(memory).unwrap()[0] = value;
        store.sync_memory(memory, &mut public).unwrap();
        assert_eq!(public.read()[0], value);
    }
    for (memory, private, value) in [(a, &mut first, b'A'), (b, &mut second, b'B')] {
        copy(&store, memory, private);
        assert_eq!(private.read(len).unwrap()[0], value);
    }
    store.memory_mut(b).unwrap()[0] = b'C';
    // Only the fixed host pairing needs to edit the two-row memory directory.
    host.faults().hide_last = Some(2);
    copy(&store, b, &mut second);
    assert_eq!(second.read(len).unwrap()[0], b'C');
    assert_eq!(store.sync_memory(b, &mut public), Err(Error::InvalidState));
    assert_eq!(store.sync_memory(b, &mut public).unwrap(), 0..len);
    assert_eq!(public.read()[0], b'C');
    assert_eq!((store.spent(), store.live()), usage);
}

/// Dropping a tail argument wait must leave the retiring activation retryable.
#[test]
fn parked_tail() {
    use std::pin::pin;
    use std::task::{Context, Waker};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty_return.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut policy = Policy::default();
    policy.set(willclimb::Resource::Fuel, willclimb::Limit::Finite(0));
    let mut task = Task::new(&host, policy);
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.values_mut().reserve(&mut task, 2)).unwrap();
    let args = [Value::I32(13), Value::I32(42)];
    for arg in args {
        stack.values_mut().put(&task, arg).unwrap();
    }
    let live = task.live();
    let mut cx = Context::from_waker(Waker::noop());
    assert!(pin!(stack.tail(&mut task, 1)).poll(&mut cx).is_pending());
    assert_eq!((stack.frame_count(), stack.label_count()), (1, 1));
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), args);
    assert_eq!((task.live(), task.spent()), (live, 0));
    {
        let mut retry = pin!(stack.tail(&mut task, 1));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_minimum().unwrap();
        run(retry).unwrap();
    }
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), [args[1]]);
    assert_eq!((task.live(), task.spent()), (live, 1));
}

/// A parked frame allocation exposes neither locals nor an orphan return label.
#[test]
fn parked_entry() {
    use std::pin::pin;
    use std::task::{Context, Waker};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/parked_entry.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut policy = Policy::default();
    policy.set(
        willclimb::Resource::MemoryBytes,
        willclimb::Limit::Finite(0),
    );
    let mut task = Task::new(&host, policy);
    let mut stack = Stack::new(&host);
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut entry = pin!(stack.call(&mut task, 0, view, view.funcs[0]));
        // The replaced slot covers the smaller return label on wasm32.
        // Stop on the frame allocation, after funding both locals.
        let grants = if usize::BITS == 32 { 2 } else { 3 };
        for _ in 0..grants {
            assert!(entry.as_mut().poll(&mut cx).is_pending());
            host.pump.request().unwrap().grant_minimum().unwrap();
        }
        assert!(entry.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(stack.values().count(), 0);
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
    assert!(stack.capacity(StackExtent::Labels) > 0);
    assert_eq!(stack.capacity(StackExtent::Frames), 0);
    // Two local declarations and one copied slot remain charged.
    assert_eq!(task.spent(), 5);
    let retained = task.live();
    {
        let mut retry = pin!(stack.call(&mut task, 0, view, view.funcs[0]));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_minimum().unwrap();
        run(retry).unwrap();
    }
    assert_eq!(
        stack.values().read_from(&task, 0).unwrap(),
        [Value::I32(0), Value::I64(0)]
    );
    assert!(task.live() > retained);
    assert_eq!(task.spent(), 9);
    run(stack.branch(&mut task, 0)).unwrap();
    assert_eq!(stack.values().count(), 0);
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));

    // A refused frame append also revokes its label, without a credit refund.
    let live = task.live();
    host.faults().refuse_after = Some(1);
    assert_eq!(
        run(stack.call(&mut task, 0, view, view.funcs[0])),
        Err(Error::Allocation)
    );
    assert_eq!(stack.values().count(), 0);
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.branch(&mut task, 0)).unwrap();
    assert_eq!((task.live(), task.spent()), (live, 17));
}

/// A branch table cannot consume its selector or pass its target while
/// moving the result past an extra operand still needs a grant.
#[test]
fn parked_branch_table() {
    parked_branch(include_str!("cases/parked_table.wat"), [8, 42, 0]);
}

/// A taken conditional branch must keep its condition through the result wait.
#[test]
fn parked_conditional_branch() {
    parked_branch(include_str!("cases/parked_if.wat"), [8, 42, -1]);
}

/// A direct transfer cannot fall through to unreachable during a result wait.
#[test]
fn parked_direct_branches() {
    parked_branch(include_str!("cases/parked_direct.wat"), [8, 9, 42]);
    parked_branch(include_str!("cases/parked_return.wat"), [8, 9, 42]);
}

/// A null branch must not discard its reference until the result can move.
#[test]
fn parked_null_branch() {
    parked_transfer(
        include_str!("cases/parked_null_branch.wat"),
        [Value::I32(8), Value::I32(42), Value::Ref(Reference::Null)],
        Value::I32(42),
    );
}

/// The non-null selector is itself a branch result.
#[test]
fn parked_non_null_branch() {
    let value = Value::Ref(Reference::Extern(7));
    parked_transfer(
        include_str!("cases/parked_non_null_branch.wat"),
        [Value::I32(8), Value::I32(42), value],
        value,
    );
}

fn parked_branch(program: &str, operands: [i32; 3]) {
    parked_transfer(program, operands.map(Value::I32), Value::I32(42));
}

fn parked_transfer(program: &str, inputs: [Value; 3], result: Value) {
    use std::pin::pin;
    use std::task::{Context, Waker};

    let host = Local::default();
    let module = parse(&host, &wat(program), Limits::default()).unwrap();
    let view = *module.metadata().unwrap().view();
    let mut policy = Policy::default();
    policy.set(willclimb::Resource::Fuel, willclimb::Limit::Finite(4));
    let mut task = Task::new(&host, policy);
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.reserve(&mut task, inputs.len(), StackExtent::Operands)).unwrap();
    for input in inputs {
        run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
        stack.values_mut().put(&task, input).unwrap();
    }
    let pc = stack.frame(&task).unwrap().pc;
    let live = task.live();
    let mut cx = Context::from_waker(Waker::noop());
    assert!(
        pin!(stack.advance(&mut task, |_| Ok(&view)))
            .poll(&mut cx)
            .is_pending()
    );
    assert_eq!(stack.frame(&task).unwrap().pc, pc);
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), inputs);
    assert_eq!(stack.label_count(), 1);
    assert_eq!((task.spent(), task.live()), (4, live));
    {
        let mut retry = pin!(stack.advance(&mut task, |_| Ok(&view)));
        for _ in 0..2 {
            assert!(retry.as_mut().poll(&mut cx).is_pending());
            host.pump.request().unwrap().grant_minimum().unwrap();
        }
        assert!(run(retry).unwrap().is_none());
    }
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), [result]);
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
    assert_eq!((task.spent(), task.live()), (6, live));
}

/// A rejected end keeps the block and its closing instruction live together.
#[test]
fn rejected_block_end() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/stack_boundaries.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    let frame = stack.frame(&task).unwrap();
    for count in [stack.label_count(), stack.frame_count()] {
        host.faults().hide_last = Some(count);
        assert_eq!(
            run(stack.advance(&mut task, |_| Ok(&view))).err(),
            Some(Error::InvalidState)
        );
        assert_eq!(stack.frame(&task).unwrap().pc, frame.pc);
        assert_eq!(stack.label_count(), 2);
    }
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    assert_eq!(stack.label_count(), 1);
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    assert_eq!((stack.frame_count(), stack.label_count()), (0, 0));
}

/// A failed fallthrough jump must keep the zero condition and the result.
#[test]
fn rejected_fallthrough() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/rejected_fallthrough.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    let inputs = [Value::I32(42), Value::I32(0)];
    for input in inputs {
        run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
        run(stack.values_mut().push(&mut task, input)).unwrap();
    }
    let frame = stack.frame(&task).unwrap();
    host.faults().hide_last = Some(stack.frame_count());
    assert_eq!(
        run(stack.advance(&mut task, |_| Ok(&view))).err(),
        Some(Error::InvalidState)
    );
    assert!(stack.frame(&task).unwrap() == frame);
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), inputs);
    assert!(
        run(stack.advance(&mut task, |_| Ok(&view)))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        stack.values().read_from(&task, 0).unwrap(),
        [Value::I32(42)]
    );
    assert_eq!(stack.label_count(), 1);
}

/// Dropping a wait for a conditional label preserves the condition and opener.
#[test]
fn parked_conditional() {
    use std::pin::pin;
    use std::task::{Context, Waker};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/parked_conditional.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = *module.metadata().unwrap().view();
    let mut policy = Policy::default();
    policy.set(willclimb::Resource::Fuel, willclimb::Limit::Finite(2));
    let mut task = Task::new(&host, policy);
    let mut stack = Stack::new(&host);
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    run(stack.values_mut().push(&mut task, Value::I32(0))).unwrap();
    let pc = stack.frame(&task).unwrap().pc;
    let mut cx = Context::from_waker(Waker::noop());
    assert!(
        pin!(stack.advance(&mut task, |_| Ok(&view)))
            .poll(&mut cx)
            .is_pending()
    );
    assert_eq!(stack.frame(&task).unwrap().pc, pc);
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), [Value::I32(0)]);
    assert_eq!(stack.label_count(), 1);
    assert_eq!(task.spent(), 2);
    {
        let mut retry = pin!(stack.advance(&mut task, |_| Ok(&view)));
        for _ in 0..2 {
            assert!(retry.as_mut().poll(&mut cx).is_pending());
            host.pump.request().unwrap().grant_minimum().unwrap();
        }
        assert!(run(retry).unwrap().is_none());
    }
    assert_eq!(task.spent(), 4);
    assert_eq!(stack.label_count(), 2);
    assert_eq!(stack.values().count(), 0);
    assert_eq!(
        stack.frame(&task).unwrap().pc.get(),
        view.control(pc.get()).unwrap().otherwise.unwrap() + 1
    );

    // If the host stops when lending the cursor, retract the new label.
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Stack::new(&host);
    run(stack.reserve(&mut task, 2, StackExtent::Labels)).unwrap();
    run(stack.call(&mut task, 0, view, view.funcs[0])).unwrap();
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    run(stack.values_mut().push(&mut task, Value::I32(1))).unwrap();
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(
        run(stack.advance(&mut task, |_| Ok(&view))).err(),
        Some(Error::Cancelled)
    );
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(stack.frame(&task).unwrap().pc, pc);
    assert_eq!(stack.values().read_from(&task, 0).unwrap(), [Value::I32(1)]);
    assert_eq!(stack.label_count(), 1);
    run(stack.advance(&mut task, |_| Ok(&view))).unwrap();
    assert_eq!(stack.values().count(), 0);
    assert_eq!(stack.label_count(), 2);
}

/// Retagging a live ordinal cannot make a struct writable as an array or vice versa.
#[test]
fn object_kind_follows_allocation() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/object_kind_follows_allocation.wat")),
        Limits::default(),
    )
    .unwrap();
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let mut heap = Heap::new(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let ins = |op, arg| Instruction { op, arg, next: 0 };
    for (ty, op) in [(0, op::STRUCT_NEW_DEFAULT), (1, op::ARRAY_NEW_DEFAULT)] {
        if ty == 1 {
            run(stack.push(&mut task, Value::I32(1))).unwrap();
        }
        run(heap.execute(
            &mut task,
            &mut stack,
            ins(op, Immediate::U32(ty)),
            context(),
        ))
        .unwrap();
        stack.pop(&task).unwrap();
    }
    for (slot, wrong, right) in [
        (0, EqRef::Array(0), EqRef::Struct(0)),
        (1, EqRef::Struct(1), EqRef::Array(1)),
    ] {
        for reference in [wrong, right] {
            run(stack.push(&mut task, Value::Ref(Reference::Eq(reference)))).unwrap();
            let set = if matches!(reference, EqRef::Array(_)) {
                run(stack.push(&mut task, Value::I32(0))).unwrap();
                ins(op::ARRAY_SET, Immediate::U32(1))
            } else {
                ins(op::STRUCT_SET, Immediate::Pair(0, 0))
            };
            run(stack.push(&mut task, Value::I32(37))).unwrap();
            let before = (task.spent(), task.live());
            let result = run(heap.execute(&mut task, &mut stack, set, context()));
            assert_eq!((task.spent(), task.live()), before);
            if reference == wrong {
                assert_eq!(heap.cell(&task, slot).unwrap(), Value::I32(0));
                assert_eq!(result, Err(Error::InvalidState));
            } else {
                result.unwrap();
                assert_eq!(heap.cell(&task, slot).unwrap(), Value::I32(37));
            }
        }
    }
}

/// Dispatch with a writable field declaration cannot edit an immutable cell.
#[test]
fn immutable_destination() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/immutable_destination.wat")),
        Limits::default(),
    )
    .unwrap();
    let context = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let mut heap = Heap::new(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    for ty in [0, 1] {
        let new = Instruction {
            op: op::STRUCT_NEW_DEFAULT,
            arg: Immediate::U32(ty),
            next: 0,
        };
        run(heap.execute(&mut task, &mut stack, new, context())).unwrap();
        run(stack.push(&mut task, Value::I32(37))).unwrap();
        let set = Instruction {
            op: op::STRUCT_SET,
            arg: Immediate::Pair(1, 0),
            next: 0,
        };
        let result = run(heap.execute(&mut task, &mut stack, set, context()));
        if ty == 0 {
            assert_eq!(heap.cell(&task, 0).unwrap(), Value::I32(0));
            assert_eq!(result, Err(Error::InvalidState));
        } else {
            result.unwrap();
            assert_eq!(heap.cell(&task, 1).unwrap(), Value::I32(37));
        }
    }
}

/// A mixed destination is rejected in full. Copying a frozen source
/// into a writable cell preserves the destination's permission.
#[test]
fn mixed_record_permissions() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    let vector = Value::V128([1; 16]);
    let values = [
        RecordCell::Mutable(Value::V128([0; 16])),
        RecordCell::Immutable(vector),
    ];
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, values.len())).unwrap();
    task.record(
        &mut records,
        values.len(),
        |_, i| Ok::<_, Error>(values[i]),
        (0, 0),
    )
    .unwrap();
    assert!(matches!(
        records.edit(&task, 0, 0..2),
        Err(Error::InvalidState)
    ));
    records.edit(&task, 0, 0..1).unwrap().copy(0, 1..2).unwrap();
    assert_eq!(records.cells(&task).unwrap(), [vector, vector]);
    records
        .edit(&task, 0, 0..1)
        .unwrap()
        .fill_with(|_| Ok(Value::V128([2; 16])))
        .unwrap();
    assert_eq!(
        records.cells(&task).unwrap(),
        [Value::V128([2; 16]), vector]
    );
}

/// A forged wider declaration must not change the cell's original packing.
#[test]
fn mutable_packed_destination() {
    let host = Local::default();
    let src = wat(include_str!("cases/mutable_packed_destination.wat"));
    let module = parse(&host, &src, Limits::default()).unwrap();
    let cx = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let mut heap = Heap::new(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let new = Instruction {
        op: op::STRUCT_NEW_DEFAULT,
        arg: Immediate::U32(0),
        next: 0,
    };
    run(heap.execute(&mut task, &mut stack, new, cx())).unwrap();
    let obj = stack.pop(&task).unwrap();
    for (ty, x) in [
        (0, Value::I32(263)),
        (1, Value::I32(65537)),
        (2, Value::I64(99)),
    ] {
        run(stack.push(&mut task, obj)).unwrap();
        run(stack.push(&mut task, x)).unwrap();
        let ins = Instruction {
            op: op::STRUCT_SET,
            arg: Immediate::Pair(ty, 0),
            next: 0,
        };
        let written = run(heap.execute(&mut task, &mut stack, ins, cx()));
        let cell = heap.cell(&task, 0);
        run(stack.push(&mut task, obj)).unwrap();
        let get = Instruction {
            op: op::STRUCT_GET_U,
            arg: Immediate::Pair(0, 0),
            next: 0,
        };
        let result = run(heap.execute(&mut task, &mut stack, get, cx()));

        assert_eq!(
            written,
            if ty == 0 {
                Ok(())
            } else {
                Err(Error::InvalidState)
            }
        );
        assert_eq!(cell, Ok(Value::I32(7)));
        result.unwrap();
        assert_eq!(stack.pop(&task).unwrap(), Value::I32(7));
    }
}

/// Substituting a nullable type must not put null into a required field.
#[test]
fn required_reference_destination() {
    let host = Local::default();
    let src = wat(include_str!("cases/required_reference_destination.wat"));
    let module = parse(&host, &src, Limits::default()).unwrap();
    let cx = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let mut heap = Heap::new(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let original = Value::Ref(Reference::Extern(0));
    run(stack.push(&mut task, original)).unwrap();
    let new = Instruction {
        op: op::STRUCT_NEW,
        arg: Immediate::U32(0),
        next: 0,
    };
    run(heap.execute(&mut task, &mut stack, new, cx())).unwrap();
    let obj = stack.pop(&task).unwrap();
    run(stack.push(&mut task, obj)).unwrap();
    run(stack.push(&mut task, Value::Ref(Reference::Null))).unwrap();
    let set = Instruction {
        op: op::STRUCT_SET,
        arg: Immediate::Pair(1, 0),
        next: 0,
    };
    let result = run(heap.execute(&mut task, &mut stack, set, cx()));
    assert_eq!(
        (result, heap.cell(&task, 0)),
        (Err(Error::InvalidState), Ok(original))
    );
    // The internal reference with the same host key is not an externref.
    run(stack.push(&mut task, obj)).unwrap();
    run(stack.push(&mut task, Value::Ref(Reference::Host(0)))).unwrap();
    let substitute = Instruction {
        arg: Immediate::Pair(2, 0),
        ..set
    };
    let result = run(heap.execute(&mut task, &mut stack, substitute, cx()));
    assert_eq!(
        (result, heap.cell(&task, 0)),
        (Err(Error::InvalidState), Ok(original))
    );
    let replacement = Value::Ref(Reference::Extern(1));
    run(stack.push(&mut task, obj)).unwrap();
    run(stack.push(&mut task, replacement)).unwrap();
    let retry = Instruction {
        arg: Immediate::Pair(0, 0),
        ..set
    };
    run(heap.execute(&mut task, &mut stack, retry, cx())).unwrap();
    assert_eq!(heap.cell(&task, 0), Ok(replacement));
    // The declaration also constrains the first value.
    run(stack.push(&mut task, Value::Ref(Reference::Host(0)))).unwrap();
    assert_eq!(
        run(heap.execute(&mut task, &mut stack, new, cx())),
        Err(Error::InvalidState)
    );
    // Clearing a nullable field preserves its hierarchy for the next write.
    let null = Value::Ref(Reference::Null);
    run(stack.push(&mut task, null)).unwrap();
    let nullable = Instruction {
        arg: Immediate::U32(1),
        ..new
    };
    run(heap.execute(&mut task, &mut stack, nullable, cx())).unwrap();
    let obj = stack.pop(&task).unwrap();
    for expected in [null, replacement, null] {
        run(stack.push(&mut task, obj)).unwrap();
        run(stack.push(&mut task, expected)).unwrap();
        run(heap.execute(&mut task, &mut stack, set, cx())).unwrap();
        run(stack.push(&mut task, obj)).unwrap();
        run(stack.push(&mut task, Value::Ref(Reference::Host(0)))).unwrap();
        let result = run(heap.execute(&mut task, &mut stack, substitute, cx()));
        assert_eq!(
            (result, heap.cell(&task, 1)),
            (Err(Error::InvalidState), Ok(expected))
        );
    }
}

/// A null-only field cannot acquire another reference in its own hierarchy.
#[test]
fn null_only_destination() {
    reject_substituted_reference("noextern", "externref", Reference::Extern(1));
}

/// The "any" hierarchy contains disjoint writable payload classes.
#[test]
fn narrow_reference_destination() {
    let integer = Reference::Eq(EqRef::I31(I31::new(7).unwrap()));
    for (declared, invalid) in [
        ("eq", Reference::Host(1)),
        ("i31", Reference::Host(1)),
        ("struct", integer),
        ("array", integer),
    ] {
        reject_substituted_reference(declared, "anyref", invalid);
    }
}

fn reject_substituted_reference(declared: &str, substitute: &str, invalid: Reference) {
    let host = Local::default();
    let src = wat(&format!(
        include_str!("cases/reject_substituted_reference.wat.in"),
        declared = declared,
        substitute = substitute,
    ));
    let module = parse(&host, &src, Limits::default()).unwrap();
    let cx = || Context {
        owner: 0,
        view: *module.metadata().unwrap().view(),
        data: &[],
        elem: willclimb_task::ElementItems::default(),
    };
    let mut heap = Heap::new(&host);
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let null = Value::Ref(Reference::Null);
    run(stack.push(&mut task, null)).unwrap();
    let new = Instruction {
        op: op::STRUCT_NEW,
        arg: Immediate::U32(0),
        next: 0,
    };
    run(heap.execute(&mut task, &mut stack, new, cx())).unwrap();
    let obj = stack.pop(&task).unwrap();
    for (ty, value, expected) in [
        (1, Value::Ref(invalid), Err(Error::InvalidState)),
        (0, null, Ok(())),
    ] {
        run(stack.push(&mut task, obj)).unwrap();
        run(stack.push(&mut task, value)).unwrap();
        let set = Instruction {
            op: op::STRUCT_SET,
            arg: Immediate::Pair(ty, 0),
            next: 0,
        };
        let result = run(heap.execute(&mut task, &mut stack, set, cx()));
        assert_eq!((result, heap.cell(&task, 0)), (expected, Ok(null)));
    }
}

/// A late type mismatch must not commit either end of a record copy.
#[test]
fn rejected_record_copy_is_retryable() {
    let values = [
        Value::I32(1),
        Value::I32(2),
        Value::I32(3),
        Value::I64(4),
        Value::I32(5),
        Value::I32(6),
    ];
    rejected_copy(values, |v| {
        RecordCell::Mutable(v.map_ref(|_| unreachable!()))
    });
}

/// Both required and ordinary source cells must pass the target's hierarchy check.
#[test]
fn rejected_hierarchy_copy_is_retryable() {
    let values = [
        Value::Ref(Reference::Extern(1)),
        Value::Ref(Reference::Extern(2)),
        Value::Ref(Reference::Extern(3)),
        Value::Ref(Reference::Host(4)),
        Value::Ref(Reference::Extern(5)),
        Value::Ref(Reference::Extern(6)),
    ];
    for required in [false, true] {
        rejected_copy(values, |v| {
            if !required && matches!(v, Value::Ref(Reference::Host(_))) {
                RecordCell::Immutable(v)
            } else {
                RecordCell::Required(willclimb_task::NonNullRef::new(v).unwrap())
            }
        });
    }
    let mut nullable = values;
    nullable[1] = Value::Ref(Reference::Null);
    rejected_copy(nullable, |v| {
        let reference = willclimb_task::NonNullRef::new(v).map_or(
            willclimb_task::NullableRef::NullExtern,
            willclimb_task::NullableRef::Present,
        );
        RecordCell::Nullable(reference)
    });
}

fn rejected_copy(values: [Value; 6], issue: impl Fn(Value) -> RecordCell) {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, values.len())).unwrap();
    task.record(
        &mut records,
        values.len(),
        |_, i| Ok::<_, Error>(issue(values[i])),
        (0, 0),
    )
    .unwrap();
    for (to, from) in [(0..2, 2..4), (4..6, 3..5)] {
        assert_eq!(
            records.edit(&task, 0, to).unwrap().copy(0, from),
            Err(Error::InvalidState)
        );
        assert_eq!(records.cells(&task).unwrap(), values);
    }
    records.edit(&task, 0, 0..2).unwrap().copy(0, 4..6).unwrap();
    assert_eq!(records.cell(&task, 0).unwrap(), values[4]);
    assert_eq!(records.cell(&task, 1).unwrap(), values[5]);
}

/// Refusing a direct return must not expose an increment that retry would repeat.
#[test]
fn cancelled_direct_return() {
    use jillclimb_wasm_host::{Reader, Stream};

    let source = wat(include_str!("cases/cancelled_direct_return.wat"));
    let host = Stop(Local::default(), AtomicUsize::new(usize::MAX));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mut prior = Stream::default();
    let checkpoint = store.snapshot(&mut prior).unwrap();
    let restore = || {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&prior.0),
            |_, _, _, _| None,
        ))
        .unwrap()
    };

    let entry = store.entry(instance, "inc").unwrap();
    host.1.store(usize::MAX, SeqCst);
    assert_eq!(
        run(store.invoke(entry, &[])).unwrap().raw(),
        [Value::I32(1)]
    );
    let checks = usize::MAX - host.1.load(SeqCst);

    let mut interrupted = restore();
    let entry = interrupted
        .entry(interrupted.instance(0).unwrap(), "inc")
        .unwrap();
    host.1.store(checks - 1, SeqCst);
    assert_eq!(
        run(interrupted.invoke(entry, &[])).err(),
        Some(Error::Cancelled)
    );
    host.1.store(usize::MAX, SeqCst);
    assert_eq!(interrupted.check(), Err(Error::InvalidState));
    assert_eq!(
        interrupted.snapshot(&mut Stream::default()).err(),
        Some(willclimb::SnapshotError::Runtime(Error::InvalidState))
    );

    let mut restored = restore();
    let entry = restored
        .entry(restored.instance(0).unwrap(), "inc")
        .unwrap();
    assert_eq!(
        run(restored.invoke(entry, &[])).unwrap().raw(),
        [Value::I32(1)]
    );
    assert_eq!(
        (restored.live(), restored.spent()),
        (store.live(), store.spent())
    );
}

/// An unwinding decoder cannot strand vacant cells beyond the last issued row.
#[cfg(panic = "unwind")]
#[test]
fn decoder_unwind_preserves_published_records() {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = willclimb_task::Records::<_, RawObject>::new(&host);
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 1)).unwrap();
    task.record(
        &mut records,
        1,
        |_, _| Ok::<_, Error>(RecordCell::Byte(19)),
        (0, 0),
    )
    .unwrap();
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 3)).unwrap();
    let paid = (task.spent(), task.live());
    for stop in 0..3 {
        let result = catch_unwind(AssertUnwindSafe(|| {
            task.record(
                &mut records,
                3,
                |_, i| {
                    if i == stop {
                        resume_unwind(Box::new(stop));
                    }
                    Ok::<_, Error>(RecordCell::Byte(77))
                },
                (0, 0),
            )
        }));
        assert_eq!(result.unwrap_err().downcast_ref::<usize>(), Some(&stop));
        assert_eq!(records.cells(&task).unwrap(), [Value::I32(19)]);
        assert_eq!((task.spent(), task.live()), paid);
    }
    let (id, _) = task
        .record(
            &mut records,
            3,
            |_, _| Ok::<_, Error>(RecordCell::Byte(41)),
            (0, 0),
        )
        .unwrap();
    assert_eq!(id, 1);
    assert_eq!(records.cell(&task, 3), Ok(Value::I32(41)));
    assert_eq!((task.spent(), task.live()), paid);
}

/// A narrow comparison refreshes the same lane regardless of the outcome.
#[test]
fn compare_exchange_refreshes_mirror_on_both_outcomes() {
    let source = wat(include_str!(
        "cases/compare_exchange_refreshes_mirror_on_both_outcomes.wat"
    ));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let compare = store.entry(instance, "compare").unwrap();
    let memory = store.memory_entry(instance, "memory").unwrap();
    let id = willclimb::MirrorId::new(0, 0).unwrap();
    let len = store.memory(memory).unwrap().len();
    let refresh = willclimb::SyncDirection::Refresh;
    let mut bytes = climb_buffer_bytes::Bytes::new(id, Some(vec![0; len]));
    let mut peer = None;
    let loan = climb_buffer_bytes::shared_mirror(id, &mut peer, bytes.mirror(len).unwrap());
    willclimb_engine::BridgeMemory::new(&mut store, memory)
        .unwrap()
        .sync_bound(loan, refresh)
        .unwrap();
    for (expected, replacement) in [(0, 0), (1, 7)] {
        let args = [Value::I64(expected), Value::I64(replacement)];
        assert_eq!(
            run(store.invoke(compare, &args)).unwrap().raw(),
            [Value::I64(0)]
        );
        let loan = climb_buffer_bytes::shared_mirror(id, &mut peer, bytes.mirror(len).unwrap());
        assert_eq!(
            willclimb_engine::BridgeMemory::new(&mut store, memory)
                .unwrap()
                .sync_bound(loan, refresh)
                .unwrap(),
            8..9
        );
        assert_eq!(bytes.read(len).unwrap()[8], 0);
    }
}

/// Rejected peers and dropped loans leave the native write pending for the bound destination.
#[test]
fn bound_refresh_acknowledges_only_after_copy() {
    use climb_buffer_bytes::{Bytes, private_mirror, shared_mirror};
    use willclimb::{MirrorId, SyncDirection};

    let host = Local::default();
    let source = wat(include_str!(
        "cases/bound_refresh_acknowledges_only_after_copy.wat"
    ));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "mem").unwrap();
    let len = store.memory(memory).unwrap().len();
    let id = MirrorId::new(0, 0).unwrap();
    let refresh = SyncDirection::Refresh;
    let mut bytes = Bytes::new(id, Some(vec![0; len]));
    let mut peer = None;
    let loan = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
    willclimb_engine::BridgeMemory::new(&mut store, memory)
        .unwrap()
        .sync_bound(loan, refresh)
        .unwrap();
    store.memory_mut(memory).unwrap()[0] = 7;
    // A foreign export cannot select the same address through a bridge loan.
    let mut foreign = Store::new(&host, Policy::default());
    let instance = run(foreign.instantiate(&module, |_, _, _| None)).unwrap();
    let exported = foreign.memory_entry(instance, "mem").unwrap();
    assert!(matches!(
        willclimb_engine::BridgeMemory::new(&mut store, exported),
        Err(Error::Argument)
    ));
    let _unused = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
    let loan = shared_mirror(id, &mut peer, bytes.mirror(len).unwrap());
    assert!(matches!(
        willclimb_engine::BridgeMemory::new(&mut store, memory)
            .unwrap()
            .sync_bound(loan, refresh),
        Err(Error::Argument)
    ));
    let mut other = None;
    let loan = private_mirror(id, false, &mut other, bytes.mirror(len).unwrap());
    assert!(matches!(
        willclimb_engine::BridgeMemory::new(&mut store, memory)
            .unwrap()
            .sync_bound(loan, refresh),
        Err(Error::Argument)
    ));
    assert_eq!(bytes.read(len).unwrap()[0], 0);
    let loan = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
    willclimb_engine::BridgeMemory::new(&mut store, memory)
        .unwrap()
        .sync_bound(loan, refresh)
        .unwrap();
    assert_eq!(bytes.read(len).unwrap()[0], 7);
}

/// A peer stop retires a pending refill before taking any offered grant.
#[test]
fn interrupted_mirror_refill() {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    use willclimb::{Limit, Resource};

    // A scheduler can move the pending refill with any peer payer.
    fn refill(
        task: &mut Task<'_, Local>,
        peer: impl willclimb_engine::MirrorPayer,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        task.charge_paired(1, peer)
    }

    let host = Local::default();
    let signal = AtomicBool::new(false);
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut task = Task::new(&host, policy);
    let mut cx = Context::from_waker(Waker::noop());
    for grant in [false, true] {
        {
            let mut charge = pin!(refill(&mut task, PeerStop(&signal)));
            assert!(charge.as_mut().poll(&mut cx).is_pending());
            if grant {
                host.pump.request().unwrap().grant_minimum().unwrap();
            }
            signal.store(true, SeqCst);
            assert_eq!(charge.poll(&mut cx), Poll::Ready(Err(Error::Cancelled)));
        }
        assert!(host.pump.request().is_none());
        assert_eq!(task.policy().limit(Resource::Fuel), Limit::Finite(0));
        assert_eq!(task.spent(), 0);
    }
}

/// Every interrupted copy can retry against the same binding and dirty range.
#[test]
fn interrupted_mirror_retry() {
    use climb_buffer_bytes::{Bytes, private_mirror};
    use willclimb::{MirrorId, SyncDirection};
    use willclimb_engine::{BridgeMemory, MemoryId, MirrorPayer};

    // Interrupt once, then let cleanup proceed with the signal clear.
    struct Pulse(Option<usize>);
    impl MirrorPayer for Pulse {
        fn stopped(&mut self) -> bool {
            let skip = self.0;
            self.0 = skip.and_then(|n| n.checked_sub(1));
            skip == Some(0)
        }
    }

    let host = Local::default();
    let source = wat(include_str!("cases/read_only_mirror_publication.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "mem").unwrap();
    let len = store.memory(memory).unwrap().len();
    let id = MirrorId::new(0, 0).unwrap();
    let mut bytes = Bytes::new(id, Some(vec![0; len]));
    let mut peer = None;
    let state = |bytes: &Bytes<Vec<u8>, _>, store: &Store<'_, Local>, peer: Option<MemoryId>| {
        (
            bytes.read(len).unwrap()[0],
            store.memory(memory).unwrap()[0],
            bytes.dirty(),
            peer.map(MemoryId::address),
        )
    };
    let mut retry = |store: &mut Store<'_, Local>, bytes: &mut Bytes<Vec<u8>, _>, direction| {
        let before = state(bytes, store, peer);
        for skip in 0.. {
            let mut pulse = Pulse(Some(skip));
            let loan = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
            let result = BridgeMemory::new(store, memory)
                .unwrap()
                .sync_bound(loan.with_payer(&mut pulse), direction);
            if pulse.0.is_some() {
                assert_ne!(skip, 0);
                result.unwrap();
                break;
            }
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(state(bytes, store, peer), before);
        }
    };
    retry(&mut store, &mut bytes, SyncDirection::Refresh);
    assert_eq!(bytes.read(len).unwrap()[0], 42);
    store.memory_mut(memory).unwrap()[0] = 3;
    retry(&mut store, &mut bytes, SyncDirection::Refresh);
    assert_eq!(bytes.read(len).unwrap()[0], 3);
    retry(&mut store, &mut bytes, SyncDirection::Publish);
    bytes.write(len).unwrap()[0] = 7;
    retry(&mut store, &mut bytes, SyncDirection::Publish);
    assert!(!bytes.dirty());
    assert_eq!(store.memory(memory).unwrap()[0], 7);
}

/// A clean publication needs no writable native storage. A dirty retry
/// must survive a refused loan and keep the original peer.
#[test]
fn read_only_mirror_publication() {
    use climb_buffer_bytes::{Bytes, private_mirror};
    use std::sync::Arc;
    use willclimb::{MirrorId, SyncDirection};
    use willclimb_engine::BridgeMemory;

    const MEMORY_ROWS: usize = 1;

    let host = Local::default();
    let source = wat(include_str!("cases/read_only_mirror_publication.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "mem").unwrap();
    let len = store.memory(memory).unwrap().len();
    let id = MirrorId::new(0, 0).unwrap();
    let mut bytes = Bytes::new(id, Some(vec![0; len]));
    let mut peer = None;
    let signal = Arc::new(AtomicBool::new(false));
    let mut sync = |bytes: &mut Bytes<Vec<u8>, _>, direction| {
        let loan = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
        BridgeMemory::new(&mut store, memory)
            .unwrap()
            .sync_bound(loan.with_payer(PeerStop(&signal)), direction)
    };
    sync(&mut bytes, SyncDirection::Refresh).unwrap();
    host.faults().hide_last = Some(len);
    assert_eq!(sync(&mut bytes, SyncDirection::Publish), Ok(0..0));
    assert_eq!(bytes.read(len).unwrap()[0], 42);
    bytes.write(len).unwrap()[0] = 7;
    assert_eq!(
        sync(&mut bytes, SyncDirection::Publish),
        Err(Error::InvalidState)
    );

    // A mutable directory loan would clear the peer's stop.

    host.faults().cancel_read = Some((MEMORY_ROWS, 0, Arc::clone(&signal)));
    host.faults().resume_write = Some(Arc::clone(&signal));
    assert_eq!(
        sync(&mut bytes, SyncDirection::Publish),
        Err(Error::Cancelled)
    );
    assert!(host.faults().resume_write.take().is_some());

    // Refusing the last row or byte must also retain the peer's stop.
    for extent in [MEMORY_ROWS, len] {
        host.faults().cancel_write = Some((extent, Arc::clone(&signal)));
        host.faults().hide_last = Some(extent);
        assert_eq!(
            sync(&mut bytes, SyncDirection::Publish),
            Err(Error::Cancelled)
        );
    }
    assert!(bytes.dirty());
    assert_eq!(sync(&mut bytes, SyncDirection::Publish), Ok(0..0));
    assert!(!bytes.dirty());
    assert_eq!(store.memory(memory).unwrap()[0], 7);

    // A truncated native prefix cannot acknowledge a clean mirror.
    let owner = peer.unwrap();
    let loan = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
    let Some(climb_buffer_bytes::Publication::Clean(ack)) =
        climb_buffer_bytes::publication(loan, owner)
    else {
        panic!("expected a clean mirror");
    };
    let short = &store.memory(memory).unwrap()[1..];
    assert!(matches!(
        ack.confirm(short),
        Err(climb_buffer_bytes::TransferError::Capacity)
    ));

    // Cancellation while reading the directory takes precedence over
    // a conflicting native write. Do not acknowledge either side.
    store.memory_mut(memory).unwrap()[0] = 8;
    let mut retry = |direction| {
        let mirror = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
        BridgeMemory::new(&mut store, memory)
            .unwrap()
            .sync_bound(mirror, direction)
    };
    host.faults().cancel_read = Some((1, 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(retry(SyncDirection::Publish), Err(Error::Cancelled));
    host.cancelled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(retry(SyncDirection::Publish), Err(Error::Argument));
    assert_eq!(retry(SyncDirection::Refresh), Ok(0..len));
    assert_eq!(bytes.read(len).unwrap()[0], 8);
    assert_eq!(store.memory(memory).unwrap()[0], 8);

    // Competing native and guest writes must keep both values pending.
    store.memory_mut(memory).unwrap()[0] = 42;
    bytes.write(len).unwrap()[0] = 7;
    for direction in [SyncDirection::Refresh, SyncDirection::Publish] {
        let mirror = private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
        assert_eq!(
            BridgeMemory::new(&mut store, memory)
                .unwrap()
                .sync_bound(mirror, direction),
            Err(Error::Argument)
        );
        assert!(bytes.dirty());
        assert_eq!(bytes.read(len).unwrap()[0], 7);
        assert_eq!(store.memory(memory).unwrap()[0], 42);
    }
}

/// Retrying a lost shared refresh reply cannot consume a later local write.
#[test]
fn shared_refresh_retry() {
    use climb_buffer_bytes::{Bytes, shared_mirror};
    use willclimb::{MirrorId, SyncDirection};
    use willclimb_engine::BridgeMemory;

    let host = Local::default();
    let source = wat(include_str!("cases/shared_refresh_retry.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "memory").unwrap();
    let len = store.memory(memory).unwrap().len();
    let id = MirrorId::new(0, 0).unwrap();
    let mut peer = None;
    let mut bytes = Bytes::new(id, Some(vec![0; len]));
    let mut sync = |bytes: &mut Bytes<_, _>, direction| {
        let loan = shared_mirror(id, &mut peer, bytes.mirror(len).unwrap());
        BridgeMemory::new(&mut store, memory)
            .unwrap()
            .sync_bound(loan, direction)
    };
    sync(&mut bytes, SyncDirection::Refresh).unwrap();
    bytes.write(len).unwrap()[0] = 42;
    assert!(sync(&mut bytes, SyncDirection::Refresh).unwrap().is_empty());
    assert!(bytes.dirty());
    sync(&mut bytes, SyncDirection::Publish).unwrap();
    assert_eq!(store.memory(memory).unwrap()[0], 42);
}

/// Cancellation while popping either store operand must precede the bounds trap.
#[test]
fn cancelled_store_operand() {
    let bytes = wat(include_str!("cases/cancelled_store_operand.wat"));
    // Four locals isolate the eight-row operand buffer. Its first four
    // reads reserve and publish the constants before the two pops.
    for skip in [4, 5] {
        let host = Local::default();
        let module = parse(&host, &bytes, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let entry = store.entry(instance, "store").unwrap();
        host.faults().cancel_read = Some((8, skip, std::sync::Arc::clone(&host.cancelled)));
        assert_eq!(run(store.invoke(entry, &[])).err(), Some(Error::Cancelled));
        assert!(host.faults().cancel_read.is_none());
    }
}

/// Popping either table operand may cancel the task before the bounds check or write.
#[test]
fn cancelled_table_operand() {
    let bytes = wat(include_str!("cases/cancelled_table_operand.wat"));
    // Four locals isolate the eight-row operand buffer. Its first four
    // reads publish the operands before table.set pops either one.
    for skip in [4, 5] {
        let host = Local::default();
        let module = parse(&host, &bytes, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let entry = store.entry(instance, "set").unwrap();
        host.faults().cancel_read = Some((8, skip, std::sync::Arc::clone(&host.cancelled)));
        assert_eq!(run(store.invoke(entry, &[])).err(), Some(Error::Cancelled));
        assert!(host.faults().cancel_read.is_none());
    }
}

/// A refused mutable loan cannot turn readable memory into a failed load.
#[test]
fn read_only_memory() {
    let source = wat(include_str!("cases/read_only_memory.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "m").unwrap();
    let len = store.memory(memory).unwrap().len();
    host.faults().hide_last = Some(len);
    for name in ["scalar", "atomic", "lane"] {
        let read = store.entry(instance, name).unwrap();
        assert_eq!(
            run(store.invoke(read, &[])).unwrap().raw(),
            [Value::I32(42)]
        );
    }
    let write = store.entry(instance, "write").unwrap();
    assert_eq!(store.memory_mut(memory).err(), Some(Error::InvalidState));
    assert_eq!(store.memory(memory).unwrap()[0], 42);
    run(store.invoke(write, &[])).unwrap();
    assert_eq!(store.memory(memory).unwrap()[0], 9);
}

/// Disjoint bulk copies require mutable storage only from the destination.
#[test]
fn read_only_copy_source() {
    let source = wat(include_str!("cases/read_only_copy_source.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let src = store.memory_entry(instance, "source").unwrap();
    let dst = store.memory_entry(instance, "target").unwrap();
    let copy = store.entry(instance, "memory").unwrap();
    let len = store.memory(src).unwrap().len();
    host.faults().hide_last = Some(len);
    run(store.invoke(copy, &[])).unwrap();
    assert_eq!(host.faults().hide_last.take(), Some(len));
    assert_eq!(store.memory(dst).unwrap()[0], 42);
    let copy = store.entry(instance, "table").unwrap();
    host.faults().hide_last = Some(97);
    assert_eq!(run(store.invoke(copy, &[])).unwrap().raw(), [Value::I32(0)]);
    assert_eq!(host.faults().hide_last.take(), Some(97));
}

/// Acknowledging a host write cannot erase its stop and publish a new
/// mutable record. Retry must recover the same ordinals and live charge.
#[test]
fn cancelled_record_mutation_before_acknowledgment() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::Arc;
    use willclimb_task::Records;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = Records::<_, RawObject>::new(&host);
    let publish = |records: &mut Records<_, RawObject>, task: &mut Task<'_, Local>, n| {
        task.record(
            records,
            1,
            |_, _| Ok::<_, Error>(RecordCell::Mutable(Value::I32(n))),
            (0, 0),
        )
        .map(|(id, _)| id)
    };
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 1)).unwrap();
    assert_eq!(publish(&mut records, &mut task, 7), Ok(0));
    run(records.room_for_row(&mut task)).unwrap();
    run(records.room_for_cells(&mut task, 1)).unwrap();
    let before = (task.live(), task.spent());
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    // Reading the header can clear a stop that should prevent editing.
    host.cancelled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let edit = records
        .edit(&task, 0, 0..1)
        .and_then(|write| write.fill_with(|_| Ok(Value::I32(8))));
    let prefix = records.cell(&task, 0);
    assert_eq!(edit, Err(Error::Cancelled));
    assert_eq!(prefix, Err(Error::Cancelled));
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(records.cell(&task, 0), Ok(Value::I32(7)));
    // Probe the header and cell extents, then each again before a vacancy.
    // Either the next read or the host vacancy request may clear a stop.
    for skip in 0..4 {
        host.faults().cancel_read = Some((1, skip, Arc::clone(&host.cancelled)));
        assert_eq!(publish(&mut records, &mut task, 9), Err(Error::Cancelled));
        host.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(records.cells(&task).unwrap(), [Value::I32(7)]);
        assert_eq!((task.live(), task.spent()), before);
    }
    // Stop first at the cell, then at the header. The next read clears it.
    for skip in [0, 1] {
        host.faults().cancel_append = Some((skip, AppendStop::Write, Arc::clone(&host.cancelled)));
        assert_eq!(publish(&mut records, &mut task, 9), Err(Error::Cancelled));
        host.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(records.cells(&task).unwrap(), [Value::I32(7)]);
        assert_eq!((task.live(), task.spent()), before);
    }
    assert_eq!(publish(&mut records, &mut task, 11), Ok(1));
    assert_eq!(
        records.cells(&task).unwrap(),
        [Value::I32(7), Value::I32(11)]
    );
    assert_eq!((task.live(), task.spent()), before);
}

/// Every host loan used to publish a tag must still permit the grant.
#[test]
fn stopped_tag_grant() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_tag_grant.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    // The second instance reuses an export witness from the first.
    for (id, loans) in [(0, 3), (1, 5)] {
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let entry = store.tag_entry(i, "e").unwrap();
        let before = (store.live(), store.spent());
        for skip in 0..loans {
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
            host.faults().cancel_read = Some((id + 1, skip, Arc::clone(&host.cancelled)));
            let grant = willclimb_engine::bridge_tag(&store, willclimb::TagId(id));
            assert!(host.faults().cancel_read.is_none());
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            assert_eq!(grant.err(), Some(Error::Cancelled));
            assert_eq!(
                willclimb_engine::bridge_tag(&store, willclimb::TagId(id)),
                Ok(entry)
            );
            assert_eq!((store.live(), store.spent()), before);
        }
    }
}

/// Neither a new allocation nor the result stack can erase an array reader's stop.
#[test]
fn stopped_array_reservation() {
    use std::sync::Arc;

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_array_reservation.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    for export in ["attempt", "read"] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let entry = store.entry(instance, export).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((117, 0, Arc::clone(&host.cancelled)));
        assert!(matches!(
            run(store.invoke(entry, &[])),
            Err(Error::Cancelled)
        ));
        host.cancelled.store(false, SeqCst);
    }
}

/// Checking the export witness cannot clear a stop from its global definition.
#[test]
fn stopped_global_grant() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_global_grant.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let g = store.global_entry(i, "g").unwrap();
    let before = (store.live(), store.spent());
    // The definition, issuing instance and bound address are separate loans.
    for skip in 0..3 {
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((1, skip, Arc::clone(&host.cancelled)));
        let grant = willclimb_engine::bridge_global(&store, g.address());
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(grant.err(), Some(Error::Cancelled));
        let retry = willclimb_engine::bridge_global(&store, g.address()).unwrap();
        assert_eq!(store.global(retry), store.global(g));
        assert_eq!((store.live(), store.spent()), before);
    }
}

/// Borrowing a Wasm header can stop its payer before a bridge grant or metadata reply.
#[test]
fn stopped_bridge_headers() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_bridge_headers.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let m = store.memory_entry(instance, "m").unwrap();
    let g = store.global_entry(instance, "g").unwrap();
    let t = store.table_entry(instance, "t").unwrap();
    let before = (store.live(), store.spent());
    let stop = || {
        host.faults().cancel_read = Some((1, 0, std::sync::Arc::clone(&host.cancelled)));
    };
    let mut alias = || {
        willclimb_engine::BridgeMemory::new(&mut store, m)
            .unwrap()
            .check_memory_alias(None, 0)
    };
    stop();
    let grant = alias();
    assert!(host.cancelled.swap(false, SeqCst));
    alias().unwrap();
    stop();
    let generation = store.memory_epoch(m);
    assert!(host.cancelled.swap(false, SeqCst));
    stop();
    let bounds = store.memory_type(m);
    assert!(host.cancelled.swap(false, SeqCst));
    stop();
    let global = store.global_type(g);
    assert!(host.cancelled.swap(false, SeqCst));
    stop();
    let table = store.table_type(t);
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(
        [
            grant.err(),
            generation.err(),
            bounds.err(),
            global.err(),
            table.err()
        ],
        [Some(Error::Cancelled); 5]
    );
    assert_eq!(store.memory_epoch(m), Ok(0));
    assert!(
        store.memory_type(m).is_ok() && store.global_type(g).is_ok() && store.table_type(t).is_ok()
    );
    assert_eq!((store.live(), store.spent()), before);
}

/// Releasing a resolver or selecting its linked declarations must not mask
/// cancellation and run an imported start function.
#[test]
fn stopped_start_declarations() {
    use std::sync::Arc;

    struct Stop<'a>(&'a Local, bool);

    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.faults().resume_read = Some(Arc::clone(&self.0.cancelled));
            if self.1 {
                self.0.faults().cancel_read = Some((2, 0, Arc::clone(&self.0.cancelled)));
            } else {
                self.0.cancelled.store(true, SeqCst);
            }
        }
    }

    let host = Local::default();
    let source = wat(include_str!("cases/exported_start.wat"));
    let importer = wat(include_str!("cases/imported_start.wat"));
    let source = parse(&host, &source, Limits::default()).unwrap();
    let importer = parse(&host, &importer, Limits::default()).unwrap();
    // The caller, labels and frames are empty. The global initializer left
    // one paid operand slot. Refusal must preserve the instance for retry.
    for (len, skip) in [(0, 0), (1, 0), (0, 1), (0, 2)] {
        let mut store = Store::new(&host, Policy::default());
        let first = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        let global = store.global_entry(first, "g").unwrap();
        let usage = (store.spent(), store.live());
        let entry = store.admit(&importer).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((len, skip, Arc::clone(&host.cancelled)));
        let result = run(entry.begin_instantiate(|s, _, name| s.grant_export(first, name)));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(1)));
        assert_eq!((store.spent(), store.live()), usage);
        run(store.instantiate(&importer, |s, _, name| s.grant_export(first, name))).unwrap();
        assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
    }
    for stop in [Some(false), Some(true), None] {
        let mut store = Store::new(&host, Policy::default());
        let first = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        let global = store.global_entry(first, "g").unwrap();
        let signal = stop.map(|read| Stop(&host, read));
        let result = run(store.instantiate(&importer, move |s, _, name| {
            let _ = &signal;
            s.grant_export(first, name)
        }));
        if stop.is_some() {
            assert!(host.faults().cancel_read.is_none());
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(store.check(), Err(Error::InvalidState));
        } else {
            result.unwrap();
            assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
        }
    }
}

/// A stop on the pending instance or type directory must precede the imported write.
#[test]
fn stopped_type_publication() {
    use std::sync::Arc;

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_type_publication.wat"));
    let importer = wat(include_str!("cases/stopped_type_publication_importer.wat"));
    let source = parse(&host, &source, Limits::default()).unwrap();
    let importer = parse(&host, &importer, Limits::default()).unwrap();
    // The two-instance directory is read back after install and again
    // before asking the resolver. Type publication follows the grant.
    for (pending, types) in [
        (Some(3), None),
        (Some(4), None),
        (None, Some(9)),
        (None, Some(8)),
        (None, None),
    ] {
        let mut store = Store::new(&host, Policy::default());
        let first = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        let global = store.global_entry(first, "g").unwrap();
        if let Some(skip) = pending {
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
            host.faults().cancel_read = Some((2, skip, Arc::clone(&host.cancelled)));
        }
        let result = run(store.instantiate(&importer, |s, _, _| {
            assert!(pending.is_none());
            if let Some(len) = types {
                host.faults().resume_read = Some(Arc::clone(&host.cancelled));
                host.faults().cancel_read = Some((len, 0, Arc::clone(&host.cancelled)));
            }
            s.grant_global(global)
        }));
        if pending.is_some() || types.is_some() {
            assert!(host.faults().cancel_read.is_none());
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(store.check(), Err(Error::InvalidState));
        } else {
            result.unwrap();
            assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
        }
    }
}

/// Neither a tag nor a global lookup may clear a stop and let start write the import.
#[test]
fn stopped_definition_import() {
    use std::sync::Arc;

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_definition_import.wat"));
    let importer = wat(include_str!("cases/stopped_definition_import_importer.wat"));
    let source = parse(&host, &source, Limits::default()).unwrap();
    let importer = parse(&host, &importer, Limits::default()).unwrap();
    for stop in [Some(("g", 5)), Some(("t", 7)), None] {
        let mut store = Store::new(&host, Policy::default());
        let first = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        let global = store.global_entry(first, "g").unwrap();
        let result = run(store.instantiate(&importer, |s, _, name| {
            let grant = s.grant_export(first, name);
            if let Some((target, len)) = stop
                && name == target
            {
                host.faults().resume_read = Some(Arc::clone(&host.cancelled));
                host.faults().cancel_read = Some((len, 0, Arc::clone(&host.cancelled)));
            }
            grant
        }));
        if stop.is_some() {
            assert!(host.faults().cancel_read.is_none());
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(store.check(), Err(Error::InvalidState));
        } else {
            result.unwrap();
            assert_eq!(store.global(global), Ok(willclimb::HostValue::I32(99)));
        }
    }
}

/// Popping a guest growth operand cannot erase a stop raised by its memory header.
#[test]
fn stopped_guest_growth_header() {
    use std::sync::Arc;
    const PAGE: usize = 65_536;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_guest_growth_header.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let f = store.entry(i, "grow").unwrap();
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    host.faults().cancel_read = Some((5, 0, Arc::clone(&host.cancelled)));
    let result = run(store.invoke(f, &[]));
    assert!(host.faults().cancel_read.is_none());
    host.faults().resume_read = None;
    host.cancelled.store(false, SeqCst);
    assert_eq!(result.err(), Some(Error::Cancelled));
    // Cancelling a direct invocation retires the store without paying for the page.
    assert_eq!(store.check(), Err(Error::InvalidState));
    assert!(store.live() < PAGE && store.spent() < PAGE);
}

/// A stopped table header or function-type lookup cannot authorize an edit.
#[test]
fn stopped_table_edit() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_table_edit.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    // Stop the table header, then each function selection loan in
    // order: definition, defining module, and original address.
    for extent in [5, 2, 1, 7] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let table = store.table_entry(i, "t").unwrap();
        let f = store.entry(i, "answer").unwrap();
        let call = store.entry(i, "call").unwrap();
        let before = store.table_get(table, 0).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((extent, 0, Arc::clone(&host.cancelled)));
        let result = run(store.table_set(table, 0, f.value()));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(store.table_get(table, 0), Ok(before));
        run(store.table_set(table, 0, f.value())).unwrap();
        assert_eq!(
            run(store.invoke(call, &[])).unwrap().raw().get(0),
            Some(Value::I32(42))
        );
    }
}

/// The object, defining module and canonical type are separate host loans.
/// A later lookup must not clear a stop and publish a structurally valid object.
#[test]
fn stopped_typed_table_edit() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_typed_table_edit.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for extent in [4, 1, 3] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let table = store.table_entry(i, "t").unwrap();
        let make = store.entry(i, "make").unwrap();
        let get = store.entry(i, "get").unwrap();
        for _ in 0..3 {
            run(store.invoke(make, &[])).unwrap();
        }
        let obj = run(store.invoke(make, &[])).unwrap().get(0).unwrap();
        let before = store.table_get(table, 0).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((extent, 0, Arc::clone(&host.cancelled)));
        let result = run(store.table_set(table, 0, obj));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(store.table_get(table, 0), Ok(before));
        run(store.table_set(table, 0, obj)).unwrap();
        assert_eq!(
            run(store.invoke(get, &[])).unwrap().raw().get(0),
            Some(Value::I32(42))
        );
    }
}

/// Neither the header loan nor the selected field can release a stopped
/// bridge reply. Rejecting a read preserves the original exception grant.
#[test]
fn stopped_exception_field() {
    use std::sync::Arc;
    use willclimb::HostValue;
    use willclimb_engine::{bridge_exception_value, bridge_payload};

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_exception_field.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(i, "t").unwrap();
    let args = [HostValue::I32(7), HostValue::I32(42)];
    let exception = run(store.exception(tag, &args)).unwrap();
    let grant = bridge_payload(&store, exception).unwrap();
    let before = (store.live(), store.spent());
    for len in [1, args.len()] {
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((len, 0, Arc::clone(&host.cancelled)));
        let result = bridge_exception_value(&store, &grant, 1);
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(
            bridge_exception_value(&store, &grant, 1),
            Ok(Value::I32(42))
        );
        assert_eq!((store.live(), store.spent()), before);
    }
}

/// The next operand or payload loan cannot erase a GC header's stop.
#[test]
fn stopped_object_header() {
    use std::sync::Arc;
    const HEADERS: usize = 11;

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_object_header.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    for op in ["copy", "get"] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let new = store.entry(instance, "new").unwrap();
        for _ in 2..HEADERS {
            run(store.invoke(new, &[])).unwrap();
        }
        let entry = store.entry(instance, op).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((HEADERS, 0, Arc::clone(&host.cancelled)));
        let error = run(store.invoke(entry, &[])).err();
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(error, Some(Error::Cancelled), "{op}");
    }
}

/// A stop before admission cannot publish the instance or poison a retry.
#[test]
fn stopped_module_admission() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_module_admission.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for resume in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        // Stop after the first single-function declaration loan.
        host.faults().cancel_read = Some((1, 0, Arc::clone(&host.cancelled)));
        host.faults().resume_read = resume.then(|| Arc::clone(&host.cancelled));
        let stopped = run(store.instantiate(&module, |_, _, _| None));
        assert!(host.faults().cancel_read.is_none());
        assert!(matches!(stopped, Err(Error::Cancelled)));
        assert!(host.cancelled.swap(false, SeqCst));
        host.faults().resume_read = None;
        assert_eq!((store.spent(), store.live()), (0, 0));
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let f = store.entry(i, "answer").unwrap();
        assert_eq!(run(store.invoke(f, &[])).unwrap().raw(), [Value::I32(42)]);
    }
}

/// Two rejecting limit sets cannot lend one another permission to enter.
#[test]
fn admission_uses_one_limit_set() {
    use willclimb::{EmbeddingLimits, Resource, Storage};

    const COMPILE: usize = 0;
    const FIRST: usize = 1;
    const SECOND: usize = 2;
    const RETRY: usize = 3;

    struct Switch {
        storage: Local,
        next: AtomicUsize,
        no_live_pages: EmbeddingLimits,
        no_memories: EmbeddingLimits,
    }
    impl Storage for Switch {
        type Buffer<T: Send + Sync> = <Local as Storage>::Buffer<T>;

        fn buffer<T>(&self) -> Self::Buffer<T>
        where
            T: Send + Sync,
        {
            self.storage.buffer()
        }

        fn cancelled(&self) -> bool {
            false
        }

        fn limits(&self) -> Option<&EmbeddingLimits> {
            match self.next.load(SeqCst) {
                COMPILE => Some(&self.no_live_pages),
                FIRST => {
                    self.next.store(SECOND, SeqCst);
                    Some(&self.no_live_pages)
                }
                SECOND => Some(&self.no_memories),
                RETRY => None,
                _ => unreachable!(),
            }
        }
    }
    impl willclimb::Host for Switch {}

    let host = Switch {
        storage: Local::default(),
        next: AtomicUsize::new(COMPILE),
        no_live_pages: EmbeddingLimits {
            memory_pages: 0,
            ..EmbeddingLimits::default()
        },
        no_memories: EmbeddingLimits {
            memories: 0,
            ..EmbeddingLimits::default()
        },
    };
    // A valid module can be compiled where it cannot be instantiated.
    let module = parse(
        &host,
        &wat(include_str!("cases/admission_uses_one_limit_set.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.next.store(FIRST, SeqCst);
    assert_eq!(
        store.admit(&module).err(),
        Some(Error::Limit(Resource::MemoryBytes))
    );
    assert_eq!(
        store.admit(&module).err(),
        Some(Error::Limit(Resource::Modules))
    );
    assert_eq!((store.spent(), store.live()), (0, 0));
    host.next.store(RETRY, SeqCst);
    let entry = store.admit(&module).unwrap();
    assert!(matches!(
        run(entry.begin_instantiate(|_, _, _| None)),
        Ok(willclimb::Step::Instance(_))
    ));
}

/// Equal slots from distinct stores cannot select or read each other's payloads.
#[test]
fn payload_preserves_issuer() {
    use willclimb::HostValue;
    use willclimb_engine::{bridge_exception_value, bridge_payload};

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_exception_field.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut stores = [7, 42].map(|value| {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let tag = store.tag_entry(i, "t").unwrap();
        let args = [HostValue::I32(0), HostValue::I32(value)];
        let exception = run(store.exception(tag, &args)).unwrap();
        (store, exception, value)
    });
    for _ in 0..stores.len() {
        let [(store, exception, value), (peer, foreign, _)] = &stores;
        assert_eq!(exception.id(), foreign.id());
        let before = (store.live(), store.spent());
        assert!(matches!(
            bridge_payload(store, *foreign),
            Err(Error::Argument)
        ));
        let grant = bridge_payload(store, *exception).unwrap();
        assert_eq!(
            bridge_exception_value(peer, &grant, 1),
            Err(Error::Argument)
        );
        assert_eq!(
            bridge_exception_value(store, &grant, 1),
            Ok(Value::I32(*value))
        );
        assert_eq!((store.live(), store.spent()), before);
        stores.reverse();
    }
}
